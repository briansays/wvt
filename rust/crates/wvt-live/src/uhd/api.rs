//! The part of UHD's C API (uhd.h) that wvt uses. rust/sim/uhd_sim.cpp checks these values and
//! layouts against the header.
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null_mut;

/// 0 is success; `uhd_get_last_error` has the text of the others.
pub type Error = c_int;
/// Each kind of object of UHD has a handle type of its own; here they are all this.
pub type Handle = *mut c_void;

pub const TUNE_AUTO: c_int = 65;
pub const START_CONTINUOUS: c_int = 97;
pub const STOP_CONTINUOUS: c_int = 111;

pub const RX_TIMEOUT: c_int = 0x1;
pub const RX_OVERFLOW: c_int = 0x8;

pub const TX_UNDERFLOW: c_int = 0x2;
pub const TX_SEQUENCE_ERROR: c_int = 0x4;
pub const TX_TIME_ERROR: c_int = 0x8;
pub const TX_UNDERFLOW_IN_PACKET: c_int = 0x10;
pub const TX_SEQUENCE_ERROR_IN_BURST: c_int = 0x20;

#[repr(C)]
pub struct TuneRequest {
    pub target_freq: f64,
    pub rf_freq_policy: c_int,
    pub rf_freq: f64,
    pub dsp_freq_policy: c_int,
    pub dsp_freq: f64,
    pub args: *mut c_char,
}
#[repr(C)]
#[derive(Default)]
pub struct TuneResult {
    pub clipped_rf_freq: f64,
    pub target_rf_freq: f64,
    pub actual_rf_freq: f64,
    pub target_dsp_freq: f64,
    pub actual_dsp_freq: f64,
}
/// Texts that `uhd_usrp_rx_info_free` frees.
#[repr(C)]
pub struct RxInfo {
    pub mboard_id: *mut c_char,
    pub mboard_name: *mut c_char,
    pub mboard_serial: *mut c_char,
    pub rx_id: *mut c_char,
    pub rx_subdev_name: *mut c_char,
    pub rx_subdev_spec: *mut c_char,
    pub rx_serial: *mut c_char,
    pub rx_antenna: *mut c_char,
}
impl Default for RxInfo {
    fn default() -> Self {
        let p = null_mut();
        RxInfo {
            mboard_id: p,
            mboard_name: p,
            mboard_serial: p,
            rx_id: p,
            rx_subdev_name: p,
            rx_subdev_spec: p,
            rx_serial: p,
            rx_antenna: p,
        }
    }
}
#[repr(C)]
pub struct StreamArgs {
    pub cpu_format: *mut c_char,
    pub otw_format: *mut c_char,
    pub args: *mut c_char,
    pub channel_list: *mut usize,
    pub n_channels: c_int,
}
#[repr(C)]
pub struct StreamCommand {
    pub stream_mode: c_int,
    pub num_samps: usize,
    pub stream_now: bool,
    pub time_spec_full_secs: i64,
    pub time_spec_frac_secs: f64,
}

extern "C" {
    pub fn uhd_usrp_make(h: *mut Handle, args: *const c_char) -> Error;
    pub fn uhd_usrp_free(h: *mut Handle) -> Error;
    pub fn uhd_usrp_find(args: *const c_char, strings_out: *mut Handle) -> Error;
    pub fn uhd_usrp_get_rx_info(h: Handle, chan: usize, info_out: *mut RxInfo) -> Error;
    pub fn uhd_usrp_rx_info_free(rx_info: *mut RxInfo) -> Error;
    pub fn uhd_usrp_get_mboard_name(
        h: Handle,
        mboard: usize,
        mboard_name_out: *mut c_char,
        strbuffer_len: usize,
    ) -> Error;
    pub fn uhd_usrp_set_clock_source(h: Handle, clock_source: *const c_char, mboard: usize) -> Error;
    pub fn uhd_usrp_get_clock_sources(h: Handle, mboard: usize, clock_sources_out: *mut Handle) -> Error;
    pub fn uhd_usrp_set_time_source(h: Handle, time_source: *const c_char, mboard: usize) -> Error;
    pub fn uhd_usrp_get_rx_num_channels(h: Handle, num_channels_out: *mut usize) -> Error;
    pub fn uhd_usrp_get_tx_num_channels(h: Handle, num_channels_out: *mut usize) -> Error;
    pub fn uhd_usrp_set_rx_rate(h: Handle, rate: f64, chan: usize) -> Error;
    pub fn uhd_usrp_get_rx_rate(h: Handle, chan: usize, rate_out: *mut f64) -> Error;
    pub fn uhd_usrp_get_rx_rates(h: Handle, chan: usize, rates_out: Handle) -> Error;
    pub fn uhd_usrp_set_tx_rate(h: Handle, rate: f64, chan: usize) -> Error;
    pub fn uhd_usrp_get_tx_rate(h: Handle, chan: usize, rate_out: *mut f64) -> Error;
    pub fn uhd_usrp_get_rx_stream(h: Handle, stream_args: *mut StreamArgs, h_out: Handle) -> Error;
    pub fn uhd_usrp_get_tx_stream(h: Handle, stream_args: *mut StreamArgs, h_out: Handle) -> Error;
    pub fn uhd_usrp_get_rx_antennas(h: Handle, chan: usize, antennas_out: *mut Handle) -> Error;
    pub fn uhd_usrp_get_tx_antennas(h: Handle, chan: usize, antennas_out: *mut Handle) -> Error;
    pub fn uhd_usrp_set_rx_antenna(h: Handle, ant: *const c_char, chan: usize) -> Error;
    pub fn uhd_usrp_set_tx_antenna(h: Handle, ant: *const c_char, chan: usize) -> Error;
    pub fn uhd_usrp_get_rx_freq_range(h: Handle, chan: usize, freq_range_out: Handle) -> Error;
    pub fn uhd_usrp_get_tx_freq_range(h: Handle, chan: usize, freq_range_out: Handle) -> Error;
    pub fn uhd_usrp_set_rx_freq(
        h: Handle,
        tune_request: *mut TuneRequest,
        chan: usize,
        tune_result: *mut TuneResult,
    ) -> Error;
    pub fn uhd_usrp_set_tx_freq(
        h: Handle,
        tune_request: *mut TuneRequest,
        chan: usize,
        tune_result: *mut TuneResult,
    ) -> Error;
    pub fn uhd_usrp_get_rx_freq(h: Handle, chan: usize, freq_out: *mut f64) -> Error;
    pub fn uhd_usrp_get_tx_freq(h: Handle, chan: usize, freq_out: *mut f64) -> Error;
    pub fn uhd_usrp_set_rx_gain(h: Handle, gain: f64, chan: usize, gain_name: *const c_char) -> Error;
    pub fn uhd_usrp_set_tx_gain(h: Handle, gain: f64, chan: usize, gain_name: *const c_char) -> Error;
    pub fn uhd_usrp_get_tx_gain(h: Handle, chan: usize, gain_name: *const c_char, gain_out: *mut f64) -> Error;
    pub fn uhd_usrp_set_rx_agc(h: Handle, enable: bool, chan: usize) -> Error;
    pub fn uhd_usrp_get_rx_gain_range(h: Handle, name: *const c_char, chan: usize, gain_range_out: Handle) -> Error;
    pub fn uhd_usrp_get_tx_gain_range(h: Handle, name: *const c_char, chan: usize, gain_range_out: Handle) -> Error;
    pub fn uhd_usrp_set_rx_bandwidth(h: Handle, bandwidth: f64, chan: usize) -> Error;
    pub fn uhd_usrp_set_tx_bandwidth(h: Handle, bandwidth: f64, chan: usize) -> Error;
    pub fn uhd_usrp_get_rx_bandwidth_range(h: Handle, chan: usize, bandwidth_range_out: Handle) -> Error;
    pub fn uhd_rx_streamer_make(h: *mut Handle) -> Error;
    pub fn uhd_rx_streamer_free(h: *mut Handle) -> Error;
    pub fn uhd_rx_streamer_max_num_samps(h: Handle, max_num_samps_out: *mut usize) -> Error;
    pub fn uhd_rx_streamer_recv(
        h: Handle,
        buffs: *const *mut c_void,
        samps_per_buff: usize,
        md: *mut Handle,
        timeout: f64,
        one_packet: bool,
        items_recvd: *mut usize,
    ) -> Error;
    pub fn uhd_rx_streamer_issue_stream_cmd(h: Handle, stream_cmd: *const StreamCommand) -> Error;
    pub fn uhd_tx_streamer_make(h: *mut Handle) -> Error;
    pub fn uhd_tx_streamer_free(h: *mut Handle) -> Error;
    pub fn uhd_tx_streamer_max_num_samps(h: Handle, max_num_samps_out: *mut usize) -> Error;
    pub fn uhd_tx_streamer_send(
        h: Handle,
        buffs: *const *const c_void,
        samps_per_buff: usize,
        md: *mut Handle,
        timeout: f64,
        items_sent: *mut usize,
    ) -> Error;
    pub fn uhd_tx_streamer_recv_async_msg(h: Handle, md: *mut Handle, timeout: f64, valid: *mut bool) -> Error;
    pub fn uhd_rx_metadata_make(handle: *mut Handle) -> Error;
    pub fn uhd_rx_metadata_free(handle: *mut Handle) -> Error;
    pub fn uhd_rx_metadata_error_code(h: Handle, error_code_out: *mut c_int) -> Error;
    pub fn uhd_rx_metadata_has_time_spec(h: Handle, result_out: *mut bool) -> Error;
    pub fn uhd_rx_metadata_time_spec(h: Handle, full_secs_out: *mut i64, frac_secs_out: *mut f64) -> Error;
    pub fn uhd_tx_metadata_make(
        handle: *mut Handle,
        has_time_spec: bool,
        full_secs: i64,
        frac_secs: f64,
        start_of_burst: bool,
        end_of_burst: bool,
    ) -> Error;
    pub fn uhd_tx_metadata_free(handle: *mut Handle) -> Error;
    pub fn uhd_async_metadata_make(handle: *mut Handle) -> Error;
    pub fn uhd_async_metadata_free(handle: *mut Handle) -> Error;
    pub fn uhd_async_metadata_event_code(h: Handle, event_code_out: *mut c_int) -> Error;
    pub fn uhd_meta_range_make(h: *mut Handle) -> Error;
    pub fn uhd_meta_range_free(h: *mut Handle) -> Error;
    pub fn uhd_meta_range_start(h: Handle, start_out: *mut f64) -> Error;
    pub fn uhd_meta_range_stop(h: Handle, stop_out: *mut f64) -> Error;
    pub fn uhd_meta_range_step(h: Handle, step_out: *mut f64) -> Error;
    pub fn uhd_string_vector_make(h: *mut Handle) -> Error;
    pub fn uhd_string_vector_free(h: *mut Handle) -> Error;
    pub fn uhd_string_vector_size(h: Handle, size_out: *mut usize) -> Error;
    pub fn uhd_string_vector_at(h: Handle, index: usize, value_out: *mut c_char, strbuffer_len: usize) -> Error;
    pub fn uhd_get_last_error(error_out: *mut c_char, strbuffer_len: usize) -> Error;
}
