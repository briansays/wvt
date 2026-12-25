#pragma once
// The part of UHD's C API that wvt uses, for the simulated USRP (uhd_sim.cpp). The types and
// functions are those of UHD's uhd.h: uhd_sim.cpp compiles with that one too.
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef enum { UHD_ERROR_NONE = 0, UHD_ERROR_INVALID_DEVICE = 1, UHD_ERROR_INDEX = 10, UHD_ERROR_KEY = 11,
    UHD_ERROR_NOT_IMPLEMENTED = 20, UHD_ERROR_USB = 21, UHD_ERROR_IO = 30, UHD_ERROR_OS = 31, UHD_ERROR_ASSERTION =
    40, UHD_ERROR_LOOKUP = 41, UHD_ERROR_TYPE = 42, UHD_ERROR_VALUE = 43, UHD_ERROR_RUNTIME = 44,
    UHD_ERROR_ENVIRONMENT = 45, UHD_ERROR_SYSTEM = 46, UHD_ERROR_EXCEPT = 47, UHD_ERROR_BOOSTEXCEPT = 60,
    UHD_ERROR_STDEXCEPT = 70, UHD_ERROR_UNKNOWN = 100 } uhd_error;
typedef enum { UHD_RX_METADATA_ERROR_CODE_NONE = 0x0, UHD_RX_METADATA_ERROR_CODE_TIMEOUT = 0x1,
    UHD_RX_METADATA_ERROR_CODE_LATE_COMMAND = 0x2, UHD_RX_METADATA_ERROR_CODE_BROKEN_CHAIN = 0x4,
    UHD_RX_METADATA_ERROR_CODE_OVERFLOW = 0x8, UHD_RX_METADATA_ERROR_CODE_ALIGNMENT = 0xC,
    UHD_RX_METADATA_ERROR_CODE_BAD_PACKET = 0xF } uhd_rx_metadata_error_code_t;
typedef enum { UHD_ASYNC_METADATA_EVENT_CODE_BURST_ACK = 0x1, UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW = 0x2,
    UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR = 0x4, UHD_ASYNC_METADATA_EVENT_CODE_TIME_ERROR = 0x8,
    UHD_ASYNC_METADATA_EVENT_CODE_UNDERFLOW_IN_PACKET = 0x10, UHD_ASYNC_METADATA_EVENT_CODE_SEQ_ERROR_IN_BURST = 0x20,
    UHD_ASYNC_METADATA_EVENT_CODE_USER_PAYLOAD = 0x40 } uhd_async_metadata_event_code_t;
typedef enum { UHD_TUNE_REQUEST_POLICY_NONE = 78, UHD_TUNE_REQUEST_POLICY_AUTO = 65, UHD_TUNE_REQUEST_POLICY_MANUAL =
    77 } uhd_tune_request_policy_t;
typedef struct { double target_freq; uhd_tune_request_policy_t rf_freq_policy; double rf_freq;
    uhd_tune_request_policy_t dsp_freq_policy; double dsp_freq; char* args; } uhd_tune_request_t;
typedef struct { double clipped_rf_freq; double target_rf_freq; double actual_rf_freq; double target_dsp_freq; double
    actual_dsp_freq; } uhd_tune_result_t;
typedef struct { char* mboard_id; char* mboard_name; char* mboard_serial; char* rx_id; char* rx_subdev_name; char*
    rx_subdev_spec; char* rx_serial; char* rx_antenna; } uhd_usrp_rx_info_t;
typedef struct { char* cpu_format; char* otw_format; char* args; size_t* channel_list; int n_channels; }
    uhd_stream_args_t;
typedef enum { UHD_STREAM_MODE_START_CONTINUOUS = 97, UHD_STREAM_MODE_STOP_CONTINUOUS = 111,
    UHD_STREAM_MODE_NUM_SAMPS_AND_DONE = 100, UHD_STREAM_MODE_NUM_SAMPS_AND_MORE = 109 } uhd_stream_mode_t;
typedef struct { uhd_stream_mode_t stream_mode; size_t num_samps; bool stream_now; int64_t time_spec_full_secs; double
    time_spec_frac_secs; } uhd_stream_cmd_t;

struct uhd_usrp;
typedef struct uhd_usrp* uhd_usrp_handle;
struct uhd_rx_streamer;
typedef struct uhd_rx_streamer* uhd_rx_streamer_handle;
struct uhd_tx_streamer;
typedef struct uhd_tx_streamer* uhd_tx_streamer_handle;
struct uhd_meta_range_t;
typedef struct uhd_meta_range_t* uhd_meta_range_handle;
struct uhd_string_vector_t;
typedef struct uhd_string_vector_t* uhd_string_vector_handle;
struct uhd_rx_metadata_t;
typedef struct uhd_rx_metadata_t* uhd_rx_metadata_handle;
struct uhd_tx_metadata_t;
typedef struct uhd_tx_metadata_t* uhd_tx_metadata_handle;
struct uhd_async_metadata_t;
typedef struct uhd_async_metadata_t* uhd_async_metadata_handle;

#ifdef __cplusplus
extern "C" {
#endif
uhd_error uhd_usrp_make(uhd_usrp_handle* h, const char* args);
uhd_error uhd_usrp_free(uhd_usrp_handle* h);
uhd_error uhd_usrp_find(const char* args, uhd_string_vector_handle* strings_out);
uhd_error uhd_usrp_get_rx_info(uhd_usrp_handle h, size_t chan, uhd_usrp_rx_info_t* info_out);
uhd_error uhd_usrp_rx_info_free(uhd_usrp_rx_info_t* rx_info);
uhd_error uhd_usrp_get_mboard_name(uhd_usrp_handle h, size_t mboard, char* mboard_name_out, size_t strbuffer_len);
uhd_error uhd_usrp_set_clock_source(uhd_usrp_handle h, const char* clock_source, size_t mboard);
uhd_error uhd_usrp_get_clock_sources(uhd_usrp_handle h, size_t mboard, uhd_string_vector_handle* clock_sources_out);
uhd_error uhd_usrp_set_time_source(uhd_usrp_handle h, const char* time_source, size_t mboard);
uhd_error uhd_usrp_get_rx_num_channels(uhd_usrp_handle h, size_t* num_channels_out);
uhd_error uhd_usrp_get_tx_num_channels(uhd_usrp_handle h, size_t* num_channels_out);
uhd_error uhd_usrp_set_rx_rate(uhd_usrp_handle h, double rate, size_t chan);
uhd_error uhd_usrp_get_rx_rate(uhd_usrp_handle h, size_t chan, double* rate_out);
uhd_error uhd_usrp_get_rx_rates(uhd_usrp_handle h, size_t chan, uhd_meta_range_handle rates_out);
uhd_error uhd_usrp_set_tx_rate(uhd_usrp_handle h, double rate, size_t chan);
uhd_error uhd_usrp_get_tx_rate(uhd_usrp_handle h, size_t chan, double* rate_out);
uhd_error uhd_usrp_get_rx_stream(uhd_usrp_handle h, uhd_stream_args_t* stream_args, uhd_rx_streamer_handle h_out);
uhd_error uhd_usrp_get_tx_stream(uhd_usrp_handle h, uhd_stream_args_t* stream_args, uhd_tx_streamer_handle h_out);
uhd_error uhd_usrp_get_rx_antennas(uhd_usrp_handle h, size_t chan, uhd_string_vector_handle* antennas_out);
uhd_error uhd_usrp_get_tx_antennas(uhd_usrp_handle h, size_t chan, uhd_string_vector_handle* antennas_out);
uhd_error uhd_usrp_set_rx_antenna(uhd_usrp_handle h, const char* ant, size_t chan);
uhd_error uhd_usrp_set_tx_antenna(uhd_usrp_handle h, const char* ant, size_t chan);
uhd_error uhd_usrp_get_rx_freq_range(uhd_usrp_handle h, size_t chan, uhd_meta_range_handle freq_range_out);
uhd_error uhd_usrp_get_tx_freq_range(uhd_usrp_handle h, size_t chan, uhd_meta_range_handle freq_range_out);
uhd_error uhd_usrp_set_rx_freq(uhd_usrp_handle h, uhd_tune_request_t* tune_request, size_t chan, uhd_tune_result_t*
    tune_result);
uhd_error uhd_usrp_set_tx_freq(uhd_usrp_handle h, uhd_tune_request_t* tune_request, size_t chan, uhd_tune_result_t*
    tune_result);
uhd_error uhd_usrp_get_rx_freq(uhd_usrp_handle h, size_t chan, double* freq_out);
uhd_error uhd_usrp_get_tx_freq(uhd_usrp_handle h, size_t chan, double* freq_out);
uhd_error uhd_usrp_set_rx_gain(uhd_usrp_handle h, double gain, size_t chan, const char* gain_name);
uhd_error uhd_usrp_set_tx_gain(uhd_usrp_handle h, double gain, size_t chan, const char* gain_name);
uhd_error uhd_usrp_get_tx_gain(uhd_usrp_handle h, size_t chan, const char* gain_name, double* gain_out);
uhd_error uhd_usrp_set_rx_agc(uhd_usrp_handle h, bool enable, size_t chan);
uhd_error uhd_usrp_get_rx_gain_range(uhd_usrp_handle h, const char* name, size_t chan, uhd_meta_range_handle
    gain_range_out);
uhd_error uhd_usrp_get_tx_gain_range(uhd_usrp_handle h, const char* name, size_t chan, uhd_meta_range_handle
    gain_range_out);
uhd_error uhd_usrp_set_rx_bandwidth(uhd_usrp_handle h, double bandwidth, size_t chan);
uhd_error uhd_usrp_set_tx_bandwidth(uhd_usrp_handle h, double bandwidth, size_t chan);
uhd_error uhd_usrp_get_rx_bandwidth_range(uhd_usrp_handle h, size_t chan, uhd_meta_range_handle bandwidth_range_out);
uhd_error uhd_rx_streamer_make(uhd_rx_streamer_handle* h);
uhd_error uhd_rx_streamer_free(uhd_rx_streamer_handle* h);
uhd_error uhd_rx_streamer_max_num_samps(uhd_rx_streamer_handle h, size_t* max_num_samps_out);
uhd_error uhd_rx_streamer_recv(uhd_rx_streamer_handle h, void** buffs, size_t samps_per_buff, uhd_rx_metadata_handle*
    md, double timeout, bool one_packet, size_t* items_recvd);
uhd_error uhd_rx_streamer_issue_stream_cmd(uhd_rx_streamer_handle h, const uhd_stream_cmd_t* stream_cmd);
uhd_error uhd_tx_streamer_make(uhd_tx_streamer_handle* h);
uhd_error uhd_tx_streamer_free(uhd_tx_streamer_handle* h);
uhd_error uhd_tx_streamer_max_num_samps(uhd_tx_streamer_handle h, size_t* max_num_samps_out);
uhd_error uhd_tx_streamer_send(uhd_tx_streamer_handle h, const void** buffs, size_t samps_per_buff,
    uhd_tx_metadata_handle* md, double timeout, size_t* items_sent);
uhd_error uhd_tx_streamer_recv_async_msg(uhd_tx_streamer_handle h, uhd_async_metadata_handle* md, double timeout,
    bool* valid);
uhd_error uhd_rx_metadata_make(uhd_rx_metadata_handle* handle);
uhd_error uhd_rx_metadata_free(uhd_rx_metadata_handle* handle);
uhd_error uhd_rx_metadata_error_code(uhd_rx_metadata_handle h, uhd_rx_metadata_error_code_t* error_code_out);
uhd_error uhd_rx_metadata_has_time_spec(uhd_rx_metadata_handle h, bool* result_out);
uhd_error uhd_rx_metadata_time_spec(uhd_rx_metadata_handle h, int64_t* full_secs_out, double* frac_secs_out);
uhd_error uhd_tx_metadata_make(uhd_tx_metadata_handle* handle, bool has_time_spec, int64_t full_secs, double
    frac_secs, bool start_of_burst, bool end_of_burst);
uhd_error uhd_tx_metadata_free(uhd_tx_metadata_handle* handle);
uhd_error uhd_async_metadata_make(uhd_async_metadata_handle* handle);
uhd_error uhd_async_metadata_free(uhd_async_metadata_handle* handle);
uhd_error uhd_async_metadata_event_code(uhd_async_metadata_handle h, uhd_async_metadata_event_code_t* event_code_out);
uhd_error uhd_meta_range_make(uhd_meta_range_handle* h);
uhd_error uhd_meta_range_free(uhd_meta_range_handle* h);
uhd_error uhd_meta_range_start(uhd_meta_range_handle h, double* start_out);
uhd_error uhd_meta_range_stop(uhd_meta_range_handle h, double* stop_out);
uhd_error uhd_meta_range_step(uhd_meta_range_handle h, double* step_out);
uhd_error uhd_string_vector_make(uhd_string_vector_handle* h);
uhd_error uhd_string_vector_free(uhd_string_vector_handle* h);
uhd_error uhd_string_vector_size(uhd_string_vector_handle h, size_t* size_out);
uhd_error uhd_string_vector_at(uhd_string_vector_handle h, size_t index, char* value_out, size_t strbuffer_len);
uhd_error uhd_get_last_error(char* error_out, size_t strbuffer_len);
#ifdef __cplusplus
}
#endif
