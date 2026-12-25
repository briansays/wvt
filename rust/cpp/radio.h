#pragma once
// The Rust radio drivers (wvt_live) as an SdrDevice and an SdrTx. The functions of
// src/device/sdr_device.h and sdr_tx.h that open and list a radio call these.
#include <memory>
#include <string>
#include <vector>

#include "device/sdr_device.h"
#include "device/sdr_tx.h"

namespace rust {
std::unique_ptr<SdrDevice> openRadio(const StreamConfig& cfg, std::string& err);
// Adds the attached devices of a driver.
void listRadios(const std::string& driver, std::vector<DeviceInfo>& out);
std::unique_ptr<SdrTx> openTransmitter(const TxConfig& cfg, std::string& err);
}  // namespace rust
