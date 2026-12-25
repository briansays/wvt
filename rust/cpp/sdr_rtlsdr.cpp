// The RTL-SDR backend with the Rust driver (wvt_live::rtlsdr).
#include "radio.h"

std::unique_ptr<SdrDevice> openRtlSdrDevice(const StreamConfig& cfg, std::string& err) { return rust::openRadio(cfg, err); }
void enumerateRtlSdr(std::vector<DeviceInfo>& out) { rust::listRadios("rtlsdr", out); }
