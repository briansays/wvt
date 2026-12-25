// The USRP backend with the Rust driver (wvt_live::uhd).
#include "radio.h"

std::unique_ptr<SdrDevice> openUhdDevice(const StreamConfig& cfg, std::string& err) { return rust::openRadio(cfg, err); }
void enumerateUhd(std::vector<DeviceInfo>& out) { rust::listRadios("uhd", out); }
std::unique_ptr<SdrTx> openUhdTx(const TxConfig& cfg, std::string& err) { return rust::openTransmitter(cfg, err); }
