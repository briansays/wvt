#pragma once
// What the simulated USRP transmits.
#include <cstdint>

struct uhd_sim_tx_state_t {
    bool burst;  // it sends: a burst has begun and not ended
    double freq, rate, gain;
    int64_t samples, outside;  // outside: numbers above 1
    double level, offset;      // of the last packet: dBFS, and Hz from the center
};
extern "C" void uhd_sim_tx_state(uhd_sim_tx_state_t* state);
