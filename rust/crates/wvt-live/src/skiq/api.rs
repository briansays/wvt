//! The part of libsidekiq that wvt uses. `rust/cpp/skiq_shim.cpp` has the functions `wvt_...`,
//! for what only the C header knows; when it compiles, the constants here are right.
use std::ffi::{c_char, c_int, c_void};

/// An error number of the library, 0 = good.
pub type Status = i32;

pub const MAX_CARDS: usize = 32;
pub const RX_HANDLES: usize = 6;
pub const TX_HANDLES: usize = 4;
/// Room for a list of RF ports.
pub const PORTS: usize = 32;

pub const XPORT_PCIE: c_int = 0;
pub const XPORT_USB: c_int = 1;
pub const XPORT_CUSTOM: c_int = 2;
pub const XPORT_NET: c_int = 3;
pub const XPORT_AUTO: c_int = 5;
pub const INIT_BASIC: c_int = 0;
pub const INIT_FULL: c_int = 1;
pub const ORDER_IQ: c_int = 1;
pub const GAIN_MANUAL: c_int = 0;
pub const GAIN_AUTO: c_int = 1;
pub const REF_EXTERNAL: c_int = 1;
pub const RX_SUCCESS: Status = 0;
pub const RX_NO_DATA: Status = -1;
pub const RX_OVERRUN: Status = -11;
pub const PORT_UNKNOWN: c_int = -1;
pub const CONFIG_FIXED: c_int = 0;
pub const CONFIG_TRX: c_int = 2;
pub const MODE_SINGLE: c_int = 0;
pub const MODE_DUAL: c_int = 1;
pub const TX_IMMEDIATE: c_int = 0;
pub const LOG_ERROR: i32 = 3;
pub const LOG_WARNING: i32 = 4;
pub const NO_WAIT: i32 = 0;
pub const WAIT_NOT_SUPPORTED: i32 = -2;

/// The limits of a handle.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Channel {
    pub lo_min: u64,
    pub lo_max: u64,
    pub rate_min: u32,
    pub rate_max: u32,
    pub resolution: i32,
    /// Quarters of a dB, only of a transmit handle.
    pub att_min: i32,
    pub att_max: i32,
    pub fixed_count: i32,
    pub trx_count: i32,
    pub fixed: [c_int; PORTS],
    pub trx: [c_int; PORTS],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Params {
    pub part: c_int,
    pub xport: c_int,
    pub serial: [c_char; 32],
    pub rx: [Channel; RX_HANDLES],
    pub tx: [Channel; TX_HANDLES],
}

// The functions of both ways with the same arguments.
pub type CountHandles = unsafe extern "C" fn(u8, *mut u8) -> Status;
pub type ListPorts = unsafe extern "C" fn(u8, c_int, *mut u8, *mut c_int, *mut u8, *mut c_int) -> Status;

extern "C" {
    pub fn wvt_skiq_read_parameters(card: u8, out: *mut Params) -> Status;
    /// `data` stays until the next call.
    pub fn wvt_skiq_receive(
        card: u8,
        hdl: *mut c_int,
        data: *mut *const i16,
        count: *mut u32,
        timestamp: *mut u64,
        overload: *mut bool,
    ) -> Status;
    /// `data` has room for `count` I/Q pairs. Null: no memory.
    pub fn wvt_skiq_tx_block_new(count: u32, data: *mut *mut i16) -> *mut c_void;
    pub fn wvt_skiq_tx_block_free(block: *mut c_void);

    pub fn skiq_register_logging(log: extern "C" fn(priority: i32, message: *const c_char));
    pub fn skiq_read_libsidekiq_version(
        major: *mut u8,
        minor: *mut u8,
        patch: *mut u8,
        label: *mut *const c_char,
    ) -> Status;
    /// `cards` has room for `MAX_CARDS`.
    pub fn skiq_get_cards(xport: c_int, count: *mut u8, cards: *mut u8) -> Status;
    pub fn skiq_get_card_from_serial_string(serial: *mut c_char, card: *mut u8) -> Status;
    pub fn skiq_is_card_avail(card: u8, owner: *mut libc::pid_t) -> Status;
    pub fn skiq_init(xport: c_int, level: c_int, cards: *mut u8, count: u8) -> Status;
    pub fn skiq_exit() -> Status;
    pub fn skiq_part_string(part: c_int) -> *const c_char;
    pub fn skiq_rf_port_string(port: c_int) -> *const c_char;
    pub fn skiq_write_ref_clock_select(card: u8, source: c_int) -> Status;
    pub fn skiq_write_iq_order_mode(card: u8, mode: c_int) -> Status;
    pub fn skiq_read_rf_port_config_avail(card: u8, fixed: *mut bool, trx: *mut bool) -> Status;
    pub fn skiq_read_rf_port_config(card: u8, config: *mut c_int) -> Status;
    pub fn skiq_write_rf_port_config(card: u8, config: c_int) -> Status;
    pub fn skiq_write_rf_port_operation(card: u8, transmit: bool) -> Status;
    pub fn skiq_write_chan_mode(card: u8, mode: c_int) -> Status;

    pub fn skiq_read_num_rx_chans(card: u8, count: *mut u8) -> Status;
    pub fn skiq_read_rx_rf_ports_avail_for_hdl(
        card: u8,
        hdl: c_int,
        fixed_count: *mut u8,
        fixed: *mut c_int,
        trx_count: *mut u8,
        trx: *mut c_int,
    ) -> Status;
    pub fn skiq_read_rx_rf_port_for_hdl(card: u8, hdl: c_int, port: *mut c_int) -> Status;
    pub fn skiq_write_rx_rf_port_for_hdl(card: u8, hdl: c_int, port: c_int) -> Status;
    pub fn skiq_write_rx_sample_rate_and_bandwidth(card: u8, hdl: c_int, rate: u32, bandwidth: u32) -> Status;
    pub fn skiq_read_rx_sample_rate_and_bandwidth(
        card: u8,
        hdl: c_int,
        rate: *mut u32,
        actual_rate: *mut f64,
        bandwidth: *mut u32,
        actual_bandwidth: *mut u32,
    ) -> Status;
    pub fn skiq_write_rx_LO_freq(card: u8, hdl: c_int, hz: u64) -> Status;
    pub fn skiq_read_rx_LO_freq(card: u8, hdl: c_int, hz: *mut u64, actual: *mut f64) -> Status;
    pub fn skiq_write_rx_gain_mode(card: u8, hdl: c_int, mode: c_int) -> Status;
    pub fn skiq_read_rx_gain_index_range(card: u8, hdl: c_int, min: *mut u8, max: *mut u8) -> Status;
    pub fn skiq_write_rx_gain(card: u8, hdl: c_int, index: u8) -> Status;
    pub fn skiq_read_rx_overload_state(card: u8, hdl: c_int, overload: *mut u8) -> Status;
    pub fn skiq_set_rx_transfer_timeout(card: u8, us: i32) -> Status;
    pub fn skiq_get_rx_transfer_timeout(card: u8, us: *mut i32) -> Status;
    pub fn skiq_start_rx_streaming(card: u8, hdl: c_int) -> Status;
    /// Ends a receive that waits.
    pub fn skiq_stop_rx_streaming(card: u8, hdl: c_int) -> Status;

    pub fn skiq_read_num_tx_chans(card: u8, count: *mut u8) -> Status;
    pub fn skiq_read_tx_rf_ports_avail_for_hdl(
        card: u8,
        hdl: c_int,
        fixed_count: *mut u8,
        fixed: *mut c_int,
        trx_count: *mut u8,
        trx: *mut c_int,
    ) -> Status;
    pub fn skiq_read_tx_rf_port_for_hdl(card: u8, hdl: c_int, port: *mut c_int) -> Status;
    pub fn skiq_write_tx_rf_port_for_hdl(card: u8, hdl: c_int, port: c_int) -> Status;
    pub fn skiq_write_tx_sample_rate_and_bandwidth(card: u8, hdl: c_int, rate: u32, bandwidth: u32) -> Status;
    pub fn skiq_read_tx_sample_rate_and_bandwidth(
        card: u8,
        hdl: c_int,
        rate: *mut u32,
        actual_rate: *mut f64,
        bandwidth: *mut u32,
        actual_bandwidth: *mut u32,
    ) -> Status;
    pub fn skiq_write_tx_LO_freq(card: u8, hdl: c_int, hz: u64) -> Status;
    pub fn skiq_read_tx_LO_freq(card: u8, hdl: c_int, hz: *mut u64, actual: *mut f64) -> Status;
    /// Quarters of a dB.
    pub fn skiq_write_tx_attenuation(card: u8, hdl: c_int, attenuation: u16) -> Status;
    pub fn skiq_read_tx_iq_resolution(card: u8, bits: *mut u8) -> Status;
    pub fn skiq_write_tx_data_flow_mode(card: u8, hdl: c_int, mode: c_int) -> Status;
    pub fn skiq_write_tx_block_size(card: u8, hdl: c_int, words: u16) -> Status;
    pub fn skiq_start_tx_streaming(card: u8, hdl: c_int) -> Status;
    pub fn skiq_stop_tx_streaming(card: u8, hdl: c_int) -> Status;
    /// Waits until the FPGA takes the block.
    pub fn skiq_transmit(card: u8, hdl: c_int, block: *mut c_void, user: *mut c_void) -> Status;
    pub fn skiq_read_tx_num_underruns(card: u8, hdl: c_int, count: *mut u32) -> Status;
}
