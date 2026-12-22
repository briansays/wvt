// What the Rust driver (wvt_live::skiq) needs from sidekiq_api.h itself: the structures, whose
// layout only the header knows, and the functions that are inline there. It also checks the
// numbers that skiq/api.rs has for the constants of the header.
#include <sidekiq_api.h>

#include <algorithm>
#include <cstdint>
#include <cstring>

#define SAME(name, value) static_assert((int)(name) == (value), #name " has another value in this SDK")
SAME(skiq_xport_type_pcie, 0);
SAME(skiq_xport_type_usb, 1);
SAME(skiq_xport_type_custom, 2);
SAME(skiq_xport_type_net, 3);
SAME(skiq_xport_type_auto, 5);
SAME(skiq_xport_init_level_basic, 0);
SAME(skiq_xport_init_level_full, 1);
SAME(skiq_iq_order_iq, 1);
SAME(skiq_rx_hdl_A1, 0);
SAME(skiq_rx_hdl_A2, 1);
SAME(skiq_rx_hdl_B1, 2);
SAME(skiq_rx_hdl_B2, 3);
SAME(skiq_rx_hdl_C1, 4);
SAME(skiq_rx_hdl_D1, 5);
SAME(skiq_rx_hdl_end, 6);
SAME(skiq_tx_hdl_A1, 0);
SAME(skiq_tx_hdl_A2, 1);
SAME(skiq_tx_hdl_B1, 2);
SAME(skiq_tx_hdl_B2, 3);
SAME(skiq_tx_hdl_end, 4);
SAME(skiq_tx_immediate_data_flow_mode, 0);
SAME(skiq_rx_gain_manual, 0);
SAME(skiq_rx_gain_auto, 1);
SAME(skiq_mpcie, 0);
SAME(skiq_m2, 1);
SAME(skiq_x2, 2);
SAME(skiq_z2, 3);
SAME(skiq_x4, 4);
SAME(skiq_m2_2280, 5);
SAME(skiq_z2p, 6);
SAME(skiq_z3u, 7);
SAME(skiq_nv100, 8);
SAME(skiq_x40, 9);
SAME(skiq_nvm2, 10);
SAME(skiq_z4, 11);
SAME(skiq_z4_mp, 12);
SAME(skiq_ref_clock_external, 1);
SAME(skiq_rx_status_success, 0);
SAME(skiq_rx_status_no_data, -1);
SAME(skiq_rx_status_error_overrun, -11);
SAME(skiq_rf_port_unknown, -1);
SAME(skiq_rf_port_config_fixed, 0);
SAME(skiq_rf_port_config_trx, 2);
SAME(skiq_chan_mode_single, 0);
SAME(skiq_chan_mode_dual, 1);
SAME(SKIQ_MAX_NUM_CARDS, 32);
SAME(SKIQ_LOG_ERROR, 3);
SAME(SKIQ_LOG_WARNING, 4);
SAME(RX_TRANSFER_NO_WAIT, 0);
SAME(RX_TRANSFER_WAIT_NOT_SUPPORTED, -2);
#undef SAME

namespace {
constexpr int kPorts = 32;  // PORTS in api.rs, also the room that the port lists of the SDK get there
static_assert(skiq_rf_port_max <= kPorts, "this SDK has more RF ports");

struct Channel {
    uint64_t loMin, loMax;
    uint32_t rateMin, rateMax;
    int32_t resolution;
    int32_t attMin, attMax;  // quarter dB, transmit only
    int32_t fixedCount, trxCount;
    int32_t fixed[kPorts], trx[kPorts];
};
struct Params {
    int32_t part, xport;
    char serial[32];
    Channel rx[skiq_rx_hdl_end], tx[skiq_tx_hdl_end];
};

template <class P>
void channel(const P& p, Channel& c) {
    c.loMin = p.lo_freq_min;
    c.loMax = p.lo_freq_max;
    c.rateMin = p.sample_rate_min;
    c.rateMax = p.sample_rate_max;
    c.resolution = p.iq_resolution;
    c.fixedCount = std::min<int>(p.num_fixed_rf_ports, skiq_rf_port_max);
    c.trxCount = std::min<int>(p.num_trx_rf_ports, skiq_rf_port_max);
    std::copy(p.fixed_rf_ports, p.fixed_rf_ports + c.fixedCount, c.fixed);
    std::copy(p.trx_rf_ports, p.trx_rf_ports + c.trxCount, c.trx);
}
}  // namespace

extern "C" {
int32_t wvt_skiq_read_parameters(uint8_t card, Params* out) {
    static skiq_param_t p;  // large; the caller holds the lock of the library
    p = skiq_param_t{};
    const int32_t r = skiq_read_parameters(card, &p);
    if (r != 0) return r;
    *out = Params{};
    out->part = p.card_param.part_type;
    out->xport = p.card_param.xport;
    const char* serial = p.card_param.serial_string;  // it may fill its array
    std::copy_n(serial, strnlen(serial, std::min(sizeof out->serial - 1, sizeof p.card_param.serial_string)), out->serial);
    for (int h = 0; h < skiq_rx_hdl_end; ++h) channel(p.rx_param[h], out->rx[h]);
    for (int h = 0; h < skiq_tx_hdl_end; ++h) {
        channel(p.tx_param[h], out->tx[h]);
        out->tx[h].attMin = p.tx_param[h].atten_quarter_db_min;
        out->tx[h].attMax = p.tx_param[h].atten_quarter_db_max;
    }
    return 0;
}

// The I/Q pairs of the next block stay until the next call. `count` is 0 for a block without any.
int32_t wvt_skiq_receive(uint8_t card, int32_t* hdl, const int16_t** data, uint32_t* count, uint64_t* timestamp,
                         bool* overload) {
    skiq_rx_hdl_t h = (skiq_rx_hdl_t)*hdl;
    skiq_rx_block_t* b = nullptr;
    uint32_t len = 0;
    *count = 0;
    const skiq_rx_status_t s = skiq_receive(card, &h, &b, &len);
    if (s != skiq_rx_status_success || !b || len <= SKIQ_RX_HEADER_SIZE_IN_BYTES) return s;
    *hdl = h;
    *data = (const int16_t*)b->data;
    *count = (uint32_t)((len - SKIQ_RX_HEADER_SIZE_IN_BYTES) / 4);
    *timestamp = b->rf_timestamp;
    *overload = b->overload != 0;
    return s;
}

// Null: no memory. `data` has room for `count` I/Q pairs.
void* wvt_skiq_tx_block_new(uint32_t count, int16_t** data) {
    skiq_tx_block_t* b = skiq_tx_block_allocate(count);
    // The samples follow the header (the SDK's skiq_tx_block_t::data).
    if (b) *data = reinterpret_cast<int16_t*>(reinterpret_cast<uint8_t*>(b) + SKIQ_TX_HEADER_SIZE_IN_BYTES);
    return b;
}
void wvt_skiq_tx_block_free(void* b) { skiq_tx_block_free((skiq_tx_block_t*)b); }
}
