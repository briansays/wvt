// The simulated Sidekiq of tools/skiq_sim, with two more variables for tests:
//   WVT_SKIQ_SIM_FAIL=NAME   the function skiq_NAME fails
//   WVT_SKIQ_SIM_LOG=FILE    adds a line for each call, but not for those that a stream
//                            repeats: their number depends on the time
#include "sim_env.h"

// These functions of the simulator get other names, and the ones below call them.
#define skiq_get_cards sim_get_cards
#define skiq_get_card_from_serial_string sim_get_card_from_serial_string
#define skiq_is_card_avail sim_is_card_avail
#define skiq_init sim_init
#define skiq_exit sim_exit
#define skiq_read_parameters sim_read_parameters
#define skiq_write_ref_clock_select sim_write_ref_clock_select
#define skiq_write_iq_order_mode sim_write_iq_order_mode
#define skiq_write_rx_rf_port_for_hdl sim_write_rx_rf_port_for_hdl
#define skiq_read_rx_rf_port_for_hdl sim_read_rx_rf_port_for_hdl
#define skiq_read_num_rx_chans sim_read_num_rx_chans
#define skiq_read_rf_port_config_avail sim_read_rf_port_config_avail
#define skiq_read_rf_port_config sim_read_rf_port_config
#define skiq_write_rf_port_config sim_write_rf_port_config
#define skiq_write_rf_port_operation sim_write_rf_port_operation
#define skiq_read_rx_rf_ports_avail_for_hdl sim_read_rx_rf_ports_avail_for_hdl
#define skiq_write_chan_mode sim_write_chan_mode
#define skiq_write_rx_sample_rate_and_bandwidth sim_write_rx_sample_rate_and_bandwidth
#define skiq_read_rx_sample_rate_and_bandwidth sim_read_rx_sample_rate_and_bandwidth
#define skiq_write_rx_LO_freq sim_write_rx_LO_freq
#define skiq_read_rx_LO_freq sim_read_rx_LO_freq
#define skiq_write_rx_gain_mode sim_write_rx_gain_mode
#define skiq_read_rx_gain_index_range sim_read_rx_gain_index_range
#define skiq_write_rx_gain sim_write_rx_gain
#define skiq_read_rx_overload_state sim_read_rx_overload_state
#define skiq_set_rx_transfer_timeout sim_set_rx_transfer_timeout
#define skiq_get_rx_transfer_timeout sim_get_rx_transfer_timeout
#define skiq_start_rx_streaming sim_start_rx_streaming
#define skiq_stop_rx_streaming sim_stop_rx_streaming
#define skiq_receive sim_receive
#define skiq_read_num_tx_chans sim_read_num_tx_chans
#define skiq_read_tx_rf_ports_avail_for_hdl sim_read_tx_rf_ports_avail_for_hdl
#define skiq_read_tx_rf_port_for_hdl sim_read_tx_rf_port_for_hdl
#define skiq_write_tx_rf_port_for_hdl sim_write_tx_rf_port_for_hdl
#define skiq_write_tx_sample_rate_and_bandwidth sim_write_tx_sample_rate_and_bandwidth
#define skiq_read_tx_sample_rate_and_bandwidth sim_read_tx_sample_rate_and_bandwidth
#define skiq_write_tx_LO_freq sim_write_tx_LO_freq
#define skiq_read_tx_LO_freq sim_read_tx_LO_freq
#define skiq_write_tx_attenuation sim_write_tx_attenuation
#define skiq_read_tx_attenuation sim_read_tx_attenuation
#define skiq_read_tx_iq_resolution sim_read_tx_iq_resolution
#define skiq_write_tx_data_flow_mode sim_write_tx_data_flow_mode
#define skiq_write_tx_block_size sim_write_tx_block_size
#define skiq_start_tx_streaming sim_start_tx_streaming
#define skiq_stop_tx_streaming sim_stop_tx_streaming
#define skiq_transmit sim_transmit
#define skiq_read_tx_num_underruns sim_read_tx_num_underruns
#include "../../tools/skiq_sim/skiq_api_sim.cpp"
#undef skiq_get_cards
#undef skiq_get_card_from_serial_string
#undef skiq_is_card_avail
#undef skiq_init
#undef skiq_exit
#undef skiq_read_parameters
#undef skiq_write_ref_clock_select
#undef skiq_write_iq_order_mode
#undef skiq_write_rx_rf_port_for_hdl
#undef skiq_read_rx_rf_port_for_hdl
#undef skiq_read_num_rx_chans
#undef skiq_read_rf_port_config_avail
#undef skiq_read_rf_port_config
#undef skiq_write_rf_port_config
#undef skiq_write_rf_port_operation
#undef skiq_read_rx_rf_ports_avail_for_hdl
#undef skiq_write_chan_mode
#undef skiq_write_rx_sample_rate_and_bandwidth
#undef skiq_read_rx_sample_rate_and_bandwidth
#undef skiq_write_rx_LO_freq
#undef skiq_read_rx_LO_freq
#undef skiq_write_rx_gain_mode
#undef skiq_read_rx_gain_index_range
#undef skiq_write_rx_gain
#undef skiq_read_rx_overload_state
#undef skiq_set_rx_transfer_timeout
#undef skiq_get_rx_transfer_timeout
#undef skiq_start_rx_streaming
#undef skiq_stop_rx_streaming
#undef skiq_receive
#undef skiq_read_num_tx_chans
#undef skiq_read_tx_rf_ports_avail_for_hdl
#undef skiq_read_tx_rf_port_for_hdl
#undef skiq_write_tx_rf_port_for_hdl
#undef skiq_write_tx_sample_rate_and_bandwidth
#undef skiq_read_tx_sample_rate_and_bandwidth
#undef skiq_write_tx_LO_freq
#undef skiq_read_tx_LO_freq
#undef skiq_write_tx_attenuation
#undef skiq_read_tx_attenuation
#undef skiq_read_tx_iq_resolution
#undef skiq_write_tx_data_flow_mode
#undef skiq_write_tx_block_size
#undef skiq_start_tx_streaming
#undef skiq_stop_tx_streaming
#undef skiq_transmit
#undef skiq_read_tx_num_underruns

namespace {
constexpr int32_t kFailed = -5;
std::string text() { return ""; }
template <class T>
std::string text(T v) { return std::to_string((long long)v); }
std::string text(char* v) { return v; }
template <class A, class... B>
std::string text(A a, B... b) { return text(a) + ", " + text(b...); }
}  // namespace

// Runs the call, or lets it fail, and writes it down with the values in `shown`.
#define LOGGED(name, params, args, shown)                                                   \
    int32_t skiq_##name params {                                                            \
        const int32_t r = simFails("WVT_SKIQ_SIM", #name) ? kFailed : (int32_t)sim_##name args; \
        simLog("WVT_SKIQ_SIM", #name, text shown, r);                                       \
        return r;                                                                           \
    }
#define REPEATED(type, name, params, args) \
    type skiq_##name params { return simFails("WVT_SKIQ_SIM", #name) ? (type)kFailed : sim_##name args; }

extern "C" {
LOGGED(get_cards, (skiq_xport_type_t xport_type, uint8_t* p_num_cards, uint8_t* p_cards), (xport_type, p_num_cards, p_cards),
       (xport_type))
LOGGED(get_card_from_serial_string, (char* p_serial_num, uint8_t* p_card), (p_serial_num, p_card), (p_serial_num))
LOGGED(is_card_avail, (uint8_t card, pid_t* p_card_owner), (card, p_card_owner), (card))
LOGGED(init, (skiq_xport_type_t type, skiq_xport_init_level_t level, uint8_t* p_card_nums, uint8_t num_cards), (type, level,
       p_card_nums, num_cards), (level, num_cards))
LOGGED(exit, (), (), ())
LOGGED(read_parameters, (uint8_t card, skiq_param_t* p_param), (card, p_param), (card))
LOGGED(write_ref_clock_select, (uint8_t card, skiq_ref_clock_select_t ref_clock_source), (card, ref_clock_source), (card,
       ref_clock_source))
LOGGED(write_iq_order_mode, (uint8_t card, skiq_iq_order_t mode), (card, mode), (card, mode))
LOGGED(write_rx_rf_port_for_hdl, (uint8_t card, skiq_rx_hdl_t hdl, skiq_rf_port_t rf_port), (card, hdl, rf_port), (card, hdl,
       rf_port))
LOGGED(read_rx_rf_port_for_hdl, (uint8_t card, skiq_rx_hdl_t hdl, skiq_rf_port_t* p_rf_port), (card, hdl, p_rf_port), (card,
       hdl))
LOGGED(read_num_rx_chans, (uint8_t card, uint8_t* p_num_rx_chans), (card, p_num_rx_chans), (card))
LOGGED(read_rf_port_config_avail, (uint8_t card, bool* p_fixed, bool* p_trx), (card, p_fixed, p_trx), (card))
LOGGED(read_rf_port_config, (uint8_t card, skiq_rf_port_config_t* p_config), (card, p_config), (card))
LOGGED(write_rf_port_config, (uint8_t card, skiq_rf_port_config_t config), (card, config), (card, config))
LOGGED(write_rf_port_operation, (uint8_t card, bool transmit), (card, transmit), (card, transmit))
LOGGED(read_rx_rf_ports_avail_for_hdl, (uint8_t card, skiq_rx_hdl_t hdl, uint8_t* p_num_fixed_rf_ports, skiq_rf_port_t*
       p_fixed_rf_port_list, uint8_t* p_num_trx_rf_ports, skiq_rf_port_t* p_trx_rf_port_list), (card, hdl,
       p_num_fixed_rf_ports, p_fixed_rf_port_list, p_num_trx_rf_ports, p_trx_rf_port_list), (card, hdl))
LOGGED(write_chan_mode, (uint8_t card, skiq_chan_mode_t mode), (card, mode), (card, mode))
LOGGED(write_rx_sample_rate_and_bandwidth, (uint8_t card, skiq_rx_hdl_t hdl, uint32_t rate, uint32_t bandwidth), (card, hdl,
       rate, bandwidth), (card, hdl, rate, bandwidth))
LOGGED(read_rx_sample_rate_and_bandwidth, (uint8_t card, skiq_rx_hdl_t hdl, uint32_t* p_rate, double* p_actual_rate,
       uint32_t* p_bandwidth, uint32_t* p_actual_bandwidth), (card, hdl, p_rate, p_actual_rate, p_bandwidth,
       p_actual_bandwidth), (card, hdl))
LOGGED(write_rx_LO_freq, (uint8_t card, skiq_rx_hdl_t hdl, uint64_t freq), (card, hdl, freq), (card, hdl, freq))
LOGGED(read_rx_LO_freq, (uint8_t card, skiq_rx_hdl_t hdl, uint64_t* p_freq, double* p_actual_freq), (card, hdl, p_freq,
       p_actual_freq), (card, hdl))
LOGGED(write_rx_gain_mode, (uint8_t card, skiq_rx_hdl_t hdl, skiq_rx_gain_t gain_mode), (card, hdl, gain_mode), (card, hdl,
       gain_mode))
LOGGED(read_rx_gain_index_range, (uint8_t card, skiq_rx_hdl_t hdl, uint8_t* p_gain_index_min, uint8_t* p_gain_index_max),
       (card, hdl, p_gain_index_min, p_gain_index_max), (card, hdl))
LOGGED(write_rx_gain, (uint8_t card, skiq_rx_hdl_t hdl, uint8_t gain_index), (card, hdl, gain_index), (card, hdl,
       gain_index))
REPEATED(int32_t, read_rx_overload_state, (uint8_t card, skiq_rx_hdl_t hdl, uint8_t* p_overload), (card, hdl, p_overload))
LOGGED(set_rx_transfer_timeout, (const uint8_t card, const int32_t timeout_us), (card, timeout_us), (card, timeout_us))
LOGGED(get_rx_transfer_timeout, (const uint8_t card, int32_t* p_timeout_us), (card, p_timeout_us), (card))
LOGGED(start_rx_streaming, (uint8_t card, skiq_rx_hdl_t hdl), (card, hdl), (card, hdl))
LOGGED(stop_rx_streaming, (uint8_t card, skiq_rx_hdl_t hdl), (card, hdl), (card, hdl))
REPEATED(skiq_rx_status_t, receive, (uint8_t card, skiq_rx_hdl_t* p_hdl, skiq_rx_block_t ** pp_block, uint32_t* p_data_len),
       (card, p_hdl, pp_block, p_data_len))
LOGGED(read_num_tx_chans, (uint8_t card, uint8_t* p_num_tx_chans), (card, p_num_tx_chans), (card))
LOGGED(read_tx_rf_ports_avail_for_hdl, (uint8_t card, skiq_tx_hdl_t hdl, uint8_t* p_num_fixed_rf_ports, skiq_rf_port_t*
       p_fixed_rf_port_list, uint8_t* p_num_trx_rf_ports, skiq_rf_port_t* p_trx_rf_port_list), (card, hdl,
       p_num_fixed_rf_ports, p_fixed_rf_port_list, p_num_trx_rf_ports, p_trx_rf_port_list), (card, hdl))
LOGGED(read_tx_rf_port_for_hdl, (uint8_t card, skiq_tx_hdl_t hdl, skiq_rf_port_t* p_rf_port), (card, hdl, p_rf_port), (card,
       hdl))
LOGGED(write_tx_rf_port_for_hdl, (uint8_t card, skiq_tx_hdl_t hdl, skiq_rf_port_t rf_port), (card, hdl, rf_port), (card, hdl,
       rf_port))
LOGGED(write_tx_sample_rate_and_bandwidth, (uint8_t card, skiq_tx_hdl_t hdl, uint32_t rate, uint32_t bandwidth), (card, hdl,
       rate, bandwidth), (card, hdl, rate, bandwidth))
LOGGED(read_tx_sample_rate_and_bandwidth, (uint8_t card, skiq_tx_hdl_t hdl, uint32_t* p_rate, double* p_actual_rate,
       uint32_t* p_bandwidth, uint32_t* p_actual_bandwidth), (card, hdl, p_rate, p_actual_rate, p_bandwidth,
       p_actual_bandwidth), (card, hdl))
LOGGED(write_tx_LO_freq, (uint8_t card, skiq_tx_hdl_t hdl, uint64_t freq), (card, hdl, freq), (card, hdl, freq))
LOGGED(read_tx_LO_freq, (uint8_t card, skiq_tx_hdl_t hdl, uint64_t* p_freq, double* p_tuned_freq), (card, hdl, p_freq,
       p_tuned_freq), (card, hdl))
LOGGED(write_tx_attenuation, (uint8_t card, skiq_tx_hdl_t hdl, uint16_t attenuation), (card, hdl, attenuation), (card, hdl,
       attenuation))
LOGGED(read_tx_attenuation, (uint8_t card, skiq_tx_hdl_t hdl, uint16_t* p_attenuation), (card, hdl, p_attenuation), (card,
       hdl))
LOGGED(read_tx_iq_resolution, (uint8_t card, uint8_t* p_dac_res), (card, p_dac_res), (card))
LOGGED(write_tx_data_flow_mode, (uint8_t card, skiq_tx_hdl_t hdl, skiq_tx_flow_mode_t mode), (card, hdl, mode), (card, hdl,
       mode))
LOGGED(write_tx_block_size, (uint8_t card, skiq_tx_hdl_t hdl, uint16_t block_size_in_words), (card, hdl,
       block_size_in_words), (card, hdl, block_size_in_words))
LOGGED(start_tx_streaming, (uint8_t card, skiq_tx_hdl_t hdl), (card, hdl), (card, hdl))
LOGGED(stop_tx_streaming, (uint8_t card, skiq_tx_hdl_t hdl), (card, hdl), (card, hdl))
REPEATED(int32_t, transmit, (uint8_t card, skiq_tx_hdl_t hdl, skiq_tx_block_t* p_block, void* p_user), (card, hdl, p_block,
       p_user))
REPEATED(int32_t, read_tx_num_underruns, (uint8_t card, skiq_tx_hdl_t hdl, uint32_t* p_num_underrun), (card, hdl,
       p_num_underrun))
}
