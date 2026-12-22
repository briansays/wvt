// The BB60 backend with the Rust driver (wvt_live::bb60).
#include "radio.h"

std::unique_ptr<SdrDevice> openBbDevice(const StreamConfig& cfg, std::string& err) { return rust::openRadio(cfg, err); }
void enumerateBb(std::vector<DeviceInfo>& out) { rust::listRadios("bb", out); }
