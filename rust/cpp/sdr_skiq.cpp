// The Sidekiq backend with the Rust driver (wvt_live::skiq).
#include "radio.h"

std::unique_ptr<SdrDevice> openSkiqDevice(const StreamConfig& cfg, std::string& err) { return rust::openRadio(cfg, err); }
void enumerateSkiq(std::vector<DeviceInfo>& out) { rust::listRadios("skiq", out); }
std::unique_ptr<SdrTx> openSkiqTx(const TxConfig& cfg, std::string& err) { return rust::openTransmitter(cfg, err); }
