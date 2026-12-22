//! Epiq Solutions Sidekiq cards, through libsidekiq of the Sidekiq SDK: mPCIe, M.2 and M.2-2280
//! (AD9361, 12 bits), X2 and X4 (ADRV9009, 16 bits), NV100 (ADRV9002, 16 bits), on PCIe or USB.
//! wvt receives on one handle and transmits on one, each the one of the chosen RF port, A1 by
//! default.
//!
//! `skiq_init` brings up the open card and `skiq_exit` ends the whole library, so one card is
//! open at a time. The receiver and the transmitter share it: the first one opens it, the last
//! one closes it. A setting of the whole card (the sample clock, the RF port configuration, the
//! channel mode, the reference) is refused when it would change what the other one runs on.
mod api;
mod rx;
mod tx;

use std::ffi::{c_char, c_int, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, PoisonError, Weak};
use std::time::Instant;

use wvt_common::{log_debug, log_error, log_info, log_warn};

use crate::device::{AtomicF64, DeviceInfo};
use api::*;
pub(crate) use rx::SkiqRx;
pub(crate) use tx::SkiqTx;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Seconds; `LONG_AGO` is before all of them.
fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
const LONG_AGO: f64 = -1e9;

/// `what` failed with this status.
fn failed(what: impl std::fmt::Display, r: Status) -> String {
    format!("{what} (libsidekiq error {r})")
}
fn check(r: Status, what: impl FnOnce() -> String) -> Result<(), String> {
    if r == 0 {
        Ok(())
    } else {
        Err(failed(what(), r))
    }
}
/// A text of the library.
///
/// # Safety
/// `p` is null or a text that stays during the call.
unsafe fn text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// The SDK prints to stdout unless it has a function for its messages.
extern "C" fn sdk_log(priority: i32, message: *const c_char) {
    // SAFETY: the library gives a text.
    let m = unsafe { text(message) };
    let m = m.trim_end_matches(['\n', '\r']);
    match priority {
        ..=LOG_ERROR => log_error!("skiq", "{m}"),
        LOG_WARNING => log_warn!("skiq", "{m}"),
        _ => log_debug!("skiq", "{m}"),
    }
}
fn register_logging() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let (mut major, mut minor, mut patch, mut label) = (0, 0, 0, null());
        // SAFETY: the values can be written; the label is a constant text.
        unsafe {
            skiq_register_logging(sdk_log);
            if skiq_read_libsidekiq_version(&mut major, &mut minor, &mut patch, &mut label) == 0 {
                log_info!("skiq", "libsidekiq {major}.{minor}.{patch}{}", text(label));
            }
        }
    });
}

// `skiq_part_t`
const PART_MPCIE: c_int = 0;
const PART_M2: c_int = 1;
/// The name, and the dB of a step of the receive gain.
fn part_info(part: c_int) -> (Option<&'static str>, f64) {
    let (name, step) = match part {
        PART_MPCIE => ("mPCIe", 1.0),
        PART_M2 => ("M.2", 1.0),
        5 => ("M.2-2280", 1.0),
        3 => ("Z2", 1.0),
        6 => ("Z2p", 1.0),
        7 => ("Z3u", 1.0),
        2 => ("X2", 0.5),
        4 => ("X4", 0.5),
        9 => ("X40", 0.5),
        8 => ("NV100", 0.5),
        10 => ("NVM2", 0.5),
        11 | 12 => ("Z4", 0.5),
        _ => return (None, 1.0),
    };
    (Some(name), step)
}
fn part_name(part: c_int) -> String {
    if let Some(n) = part_info(part).0 {
        return n.into();
    }
    // SAFETY: the library gives a constant text or null.
    let name = unsafe { text(skiq_part_string(part)) };
    if name.is_empty() {
        "card".into()
    } else {
        name
    }
}
/// The mPCIe and the M.2 have the reference clock only in their stored settings.
fn reference_error(part: c_int, r: Status) -> String {
    let stored = "; the M.2 and mPCIe select it only in their stored settings (the SDK's ref_clock app)";
    failed("cannot select the external reference clock", r)
        + if [PART_M2, PART_MPCIE].contains(&part) { stored } else { "" }
}
fn serial(p: &Params) -> String {
    // SAFETY: the shim ends the text.
    unsafe { text(p.serial.as_ptr()) }
}
fn label(p: &Params) -> String {
    let mut s = format!("Sidekiq {}", part_name(p.part));
    let serial = serial(p);
    if !serial.is_empty() {
        s += &format!(" serial {serial}");
    }
    let xport = match p.xport {
        XPORT_PCIE => " (PCIe)",
        XPORT_USB => " (USB)",
        XPORT_NET => " (network)",
        XPORT_CUSTOM => " (custom)",
        _ => "",
    };
    s + xport
}

const HANDLES: [&str; RX_HANDLES] = ["A1", "A2", "B1", "B2", "C1", "D1"];
/// A2 and B2 work only in the dual channel mode.
fn needs_dual(hdl: c_int) -> bool {
    hdl == 1 || hdl == 3
}
fn config_name(config: c_int) -> &'static str {
    if config == CONFIG_TRX {
        "TRX"
    } else {
        "fixed"
    }
}

/// The library is one for the process: the list of the cards, open and close take this lock.
static LIBRARY: Mutex<Weak<Card>> = Mutex::new(Weak::new());

/// The open card, which the receiver and the transmitter share.
struct Card {
    num: u8,
    params: Params,
    description: String,
    /// For the list: an open card cannot be probed.
    info: DeviceInfo,
    /// The RF port configurations that the card has.
    fixed_ok: bool,
    trx_ok: bool,
    /// Held while a user sets up the card.
    users: Mutex<Users>,
    /// The last transmit event that can move the receive timestamps of an AD9361 card.
    slip_at: AtomicF64,
}
#[derive(Default)]
struct Users {
    rx: Option<User>,
    tx: Option<User>,
    /// The RF port configuration.
    config: c_int,
}
/// What the other user must not change.
#[derive(Clone, Copy)]
struct User {
    rate: f64,
    trx: bool,
    dual: bool,
}
fn close_library(num: u8) {
    // SAFETY: no user of the card is left.
    unsafe { skiq_exit() };
    log_debug!("skiq", "card {num} closed");
}
impl Drop for Card {
    fn drop(&mut self) {
        let _library = lock(&LIBRARY);
        close_library(self.num);
    }
}

fn cards() -> Vec<u8> {
    let (mut n, mut all) = (0, [0; MAX_CARDS]);
    // SAFETY: the list has the room that the library wants.
    if unsafe { skiq_get_cards(XPORT_AUTO, &mut n, all.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    all[..usize::from(n).min(MAX_CARDS)].to_vec()
}
/// Good, or the status and the process that has the card.
fn available(card: u8) -> Result<(), (Status, libc::pid_t)> {
    let mut owner = 0;
    // SAFETY: `owner` can be written.
    match unsafe { skiq_is_card_avail(card, &mut owner) } {
        0 => Ok(()),
        r => Err((r, owner)),
    }
}
/// "": the first free card; "#N": card number N; else a serial number.
fn find_card(args: &str) -> Result<u8, String> {
    let all = cards();
    if args.is_empty() {
        let first = all.first().ok_or(
            "no Sidekiq card found (are the SDK's kernel modules loaded? for USB, is the udev rule installed?)",
        )?;
        return Ok(*all.iter().find(|c| available(**c).is_ok()).unwrap_or(first));
    }
    if let Some(n) = args.strip_prefix('#') {
        let n = n.trim_start().parse::<i64>().ok().filter(|n| (0..MAX_CARDS as i64).contains(n));
        let n = n
            .map(|n| n as u8)
            .ok_or_else(|| format!("Sidekiq card number must be #0 to #{} (got '{args}')", MAX_CARDS - 1))?;
        return if all.contains(&n) { Ok(n) } else { Err(format!("no Sidekiq card {args}")) };
    }
    let mut card = 0;
    let serial = CString::new(args).map(CString::into_raw).unwrap_or(null_mut());
    // SAFETY: the text is a copy that the library may change, but not make longer; it goes
    // back to Rust after the call.
    let found = !serial.is_null()
        && unsafe {
            let r = skiq_get_card_from_serial_string(serial, &mut card);
            drop(CString::from_raw(serial));
            r == 0
        };
    if found {
        Ok(card)
    } else {
        Err(format!("no Sidekiq card with serial number {args}"))
    }
}

impl Card {
    /// The open card if `args` selects it (or is empty), else a new one.
    fn acquire(args: &str) -> Result<Arc<Card>, String> {
        register_logging();
        let mut library = lock(&LIBRARY);
        if let Some(c) = library.upgrade() {
            let same = [c.info.args.as_str(), &c.info.serial, &format!("#{}", c.num), ""].contains(&args);
            let other = format!("{} is open already (wvt opens one Sidekiq at a time)", c.description);
            // The lock goes first: the last user of the card takes it.
            drop(library);
            return if same { Ok(c) } else { Err(other) };
        }
        let mut num = find_card(args)?;
        available(num).map_err(|(r, owner)| match owner {
            1.. => format!("Sidekiq card {num} is in use by process {owner}"),
            _ => failed(format!("Sidekiq card {num} is not available"), r),
        })?;
        let t0 = Instant::now();
        // SAFETY: one card number.
        check(unsafe { skiq_init(XPORT_AUTO, INIT_FULL, &mut num, 1) }, || {
            format!("cannot initialize Sidekiq card {num}")
        })
        .map_err(|e| e + " (are the SDK's kernel modules loaded? does the SDK's sidekiq_probe see the card?)")?;
        log_debug!("skiq", "card {num} initialized in {:.0} ms", t0.elapsed().as_secs_f64() * 1e3);
        let params = read_params(num).map_err(|r| {
            close_library(num);
            failed("cannot read the Sidekiq card parameters", r)
        })?;
        let (serial, description) = (serial(&params), label(&params));
        let info = DeviceInfo {
            driver: "skiq".into(),
            args: if serial.is_empty() { format!("#{num}") } else { serial.clone() },
            label: description.clone(),
            product: part_name(params.part),
            serial,
        };
        let (mut fixed_ok, mut trx_ok, mut config) = (true, false, CONFIG_FIXED);
        // SAFETY: the card is open; the values can be written.
        unsafe {
            let r = skiq_read_rf_port_config_avail(num, &mut fixed_ok, &mut trx_ok);
            if r != 0 || (!fixed_ok && !trx_ok) {
                (fixed_ok, trx_ok) = (true, false);
            }
            if skiq_read_rf_port_config(num, &mut config) != 0 {
                config = CONFIG_FIXED;
            }
        }
        let card = Arc::new(Card {
            num,
            params,
            description,
            info,
            fixed_ok,
            trx_ok,
            users: Mutex::new(Users { config, ..Default::default() }),
            slip_at: AtomicF64::new(LONG_AGO),
        });
        *library = Arc::downgrade(&card);
        Ok(card)
    }
    fn part(&self) -> String {
        part_name(self.params.part)
    }
}
/// The lock of the library is held.
fn read_params(card: u8) -> Result<Params, Status> {
    let mut p = std::mem::MaybeUninit::uninit();
    // SAFETY: the shim writes all of it when it gives 0.
    match unsafe { wvt_skiq_read_parameters(card, p.as_mut_ptr()) } {
        // SAFETY: as above.
        0 => Ok(unsafe { p.assume_init() }),
        r => Err(r),
    }
}

pub(crate) fn enumerate() -> Vec<DeviceInfo> {
    register_logging();
    let library = lock(&LIBRARY);
    if let Some(c) = library.upgrade() {
        let info = c.info.clone();
        drop(library); // before the card, as above
        return vec![info];
    }
    let cards = cards();
    let mut free = Vec::new();
    let one = |&card: &u8| {
        let mut label = format!("Sidekiq card {card}");
        match available(card) {
            Ok(()) => free.push(card),
            Err((_, owner @ 1..)) => label += &format!(" (in use by process {owner})"),
            Err(_) => {}
        }
        DeviceInfo { driver: "skiq".into(), args: format!("#{card}"), label, ..Default::default() }
    };
    let mut found: Vec<DeviceInfo> = cards.iter().map(one).collect();
    // The basic start reads the part, the serial number and the transport.
    // SAFETY: a list of card numbers and its length.
    let started =
        !free.is_empty() && unsafe { skiq_init(XPORT_AUTO, INIT_BASIC, free.as_mut_ptr(), free.len() as u8) } == 0;
    if started {
        for (d, card) in found.iter_mut().zip(&cards).filter(|(_, c)| free.contains(c)) {
            let Ok(p) = read_params(*card) else { continue };
            let serial = serial(&p);
            if !serial.is_empty() {
                (d.args, d.serial) = (serial.clone(), serial);
            }
            (d.label, d.product) = (label(&p), part_name(p.part));
        }
        // SAFETY: the library is open, and only here.
        unsafe { skiq_exit() };
    }
    found
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Receive,
    Transmit,
}
/// An RF port of a handle.
#[derive(Debug, Clone)]
struct Port {
    hdl: c_int,
    rf: c_int,
    /// "J3"
    name: String,
    /// It receives and transmits, one at a time.
    trx: bool,
    tx: bool,
}
impl Port {
    /// The name in lists and for `--antenna`: "J3 (RX A2)", "J1 (TRX A1)", "J1 (TX A1)".
    fn label(&self) -> String {
        let way = match (self.trx, self.tx) {
            (true, _) => "TRX",
            (_, true) => "TX",
            _ => "RX",
        };
        format!("{} ({way} {})", self.name, HANDLES[self.hdl as usize])
    }
    /// By its label, else the first one with this port name, in any case.
    fn find<'a>(ports: &'a [Port], name: &[u8]) -> Option<&'a Port> {
        let by = |f: fn(&Port) -> String| ports.iter().find(move |p| f(p).as_bytes().eq_ignore_ascii_case(name));
        by(Port::label).or_else(|| by(|p| p.name.clone()))
    }
    fn list(ports: &[Port]) -> String {
        ports.iter().map(Port::label).collect::<Vec<_>>().join(", ")
    }
}
fn port_name(rf: c_int) -> String {
    if rf == PORT_UNKNOWN {
        return String::new();
    }
    // SAFETY: the library gives a constant text or null.
    unsafe { text(skiq_rf_port_string(rf)) }
}

/// The number of handles, and their ports. The SDK has a list of fixed ports and one of TRX
/// ports for each handle; a list works only in its RF port configuration, which is one for the
/// whole card.
fn list_ports(card: &Card, way: Way) -> (usize, Vec<Port>) {
    let (count, avail, what, all) = match way {
        Way::Receive => (
            skiq_read_num_rx_chans as CountHandles,
            skiq_read_rx_rf_ports_avail_for_hdl as ListPorts,
            "receive",
            &card.params.rx[..],
        ),
        Way::Transmit => (
            skiq_read_num_tx_chans as CountHandles,
            skiq_read_tx_rf_ports_avail_for_hdl as ListPorts,
            "transmit",
            &card.params.tx[..],
        ),
    };
    let mut n = 1u8;
    // SAFETY: the card is open, here and below; `n` can be written.
    if unsafe { count(card.num, &mut n) } != 0 || n == 0 {
        n = 1;
    }
    let handles = usize::from(n).min(all.len());
    let mut ports = Vec::new();
    for (hdl, known) in (0..).zip(&all[..handles]) {
        let (mut fixed, mut trx, mut fixed_count, mut trx_count) = ([0; PORTS], [0; PORTS], 0u8, 0u8);
        // SAFETY: the lists have more room than the SDK has ports.
        let r = unsafe { avail(card.num, hdl, &mut fixed_count, fixed.as_mut_ptr(), &mut trx_count, trx.as_mut_ptr()) };
        if r != 0 {
            (fixed, trx) = (known.fixed, known.trx);
            (fixed_count, trx_count) = (known.fixed_count as u8, known.trx_count as u8);
        }
        let mut add = |list: &[c_int; PORTS], count: u8, trx: bool| {
            for &rf in list.iter().take(count.into()) {
                let name = port_name(rf);
                if !name.is_empty() {
                    ports.push(Port { hdl, rf, name, trx, tx: way == Way::Transmit && !trx });
                }
            }
        };
        if card.fixed_ok {
            add(&fixed, fixed_count, false);
        }
        if card.trx_ok {
            add(&trx, trx_count, true);
        }
    }
    let list = if ports.is_empty() { "none listed".into() } else { Port::list(&ports) };
    log_debug!("skiq", "{handles} {what} handle(s), ports: {list}");
    (handles, ports)
}

/// The nearest number; a half goes away from 0.
fn round(v: f64) -> i64 {
    v.round() as i64
}
/// The bandwidth to ask for: without one, 80 % of the rate.
fn bandwidth(asked: f64, rate: f64) -> u32 {
    (if asked > 0.0 { asked } else { 0.8 * rate }).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_names() {
        let port = |name: &str, hdl, trx, tx| Port { hdl, rf: 0, name: name.into(), trx, tx };
        let ports = [
            port("J1", 0, false, false),
            port("J2", 0, false, false),
            port("J1", 0, true, false),
            port("J3", 1, false, false),
        ];
        assert_eq!(Port::list(&ports), "J1 (RX A1), J2 (RX A1), J1 (TRX A1), J3 (RX A2)");
        assert_eq!(port("J1", 0, false, true).label(), "J1 (TX A1)");
        let find = |name: &str| Port::find(&ports, name.as_bytes()).map(Port::label);
        for (name, label) in
            [("J1 (TRX A1)", "J1 (TRX A1)"), ("j3 (rx a2)", "J3 (RX A2)"), ("J1", "J1 (RX A1)"), ("j3", "J3 (RX A2)")]
        {
            assert_eq!(find(name).as_deref(), Some(label));
        }
        for name in ["J9", "J3 (RX B1)", ""] {
            assert_eq!(find(name), None);
        }
    }
}
