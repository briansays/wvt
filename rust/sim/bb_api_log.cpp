// The simulated BB60 of tools/bb_sim, with two more variables for tests:
//   WVT_BB_SIM_FAIL=NAME   the function bbNAME fails
//   WVT_BB_SIM_LOG=FILE    adds a line for each call that changes the device
#define _USE_MATH_DEFINES
#include "sim_env.h"

// The functions of the simulator get other names, and the ones below call them.
#define bbGetSerialNumberList2 sim_GetSerialNumberList2
#define bbOpenDevice sim_OpenDevice
#define bbOpenDeviceBySerialNumber sim_OpenDeviceBySerialNumber
#define bbCloseDevice sim_CloseDevice
#define bbGetSerialNumber sim_GetSerialNumber
#define bbGetDeviceType sim_GetDeviceType
#define bbConfigureIO sim_ConfigureIO
#define bbConfigureIQDataType sim_ConfigureIQDataType
#define bbConfigureIQCenter sim_ConfigureIQCenter
#define bbConfigureRefLevel sim_ConfigureRefLevel
#define bbConfigureGainAtten sim_ConfigureGainAtten
#define bbConfigureIQ sim_ConfigureIQ
#define bbInitiate sim_Initiate
#define bbAbort sim_Abort
#define bbQueryIQParameters sim_QueryIQParameters
#define bbGetIQUnpacked sim_GetIQUnpacked
#define bbGetErrorString sim_GetErrorString
#include "../../tools/bb_sim/bb_api_sim.cpp"
#undef bbGetSerialNumberList2
#undef bbOpenDevice
#undef bbOpenDeviceBySerialNumber
#undef bbCloseDevice
#undef bbGetSerialNumber
#undef bbGetDeviceType
#undef bbConfigureIO
#undef bbConfigureIQDataType
#undef bbConfigureIQCenter
#undef bbConfigureRefLevel
#undef bbConfigureGainAtten
#undef bbConfigureIQ
#undef bbInitiate
#undef bbAbort
#undef bbQueryIQParameters
#undef bbGetIQUnpacked
#undef bbGetErrorString

namespace {
// Runs the call, or lets it fail, and writes it down.
template <class F>
bbStatus call(const char* name, const std::string& args, F f) {
    const bbStatus s = simFails("WVT_BB_SIM", name) ? bbInvalidParameterErr : f();
    simLog("WVT_BB_SIM", name, args, s);
    return s;
}
std::string text(double v) { return simNumber(v); }
std::string text(int v) { return std::to_string(v); }
std::string text(uint32_t v) { return std::to_string(v); }
template <class A, class... B>
std::string text(A a, B... b) { return text(a) + ", " + text(b...); }
}  // namespace

extern "C" {
bbStatus bbGetSerialNumberList2(int s[BB_MAX_DEVICES], int t[BB_MAX_DEVICES], int* n) {
    return call("GetSerialNumberList2", "", [&] { return sim_GetSerialNumberList2(s, t, n); });
}
bbStatus bbOpenDevice(int* d) {
    return call("OpenDevice", "", [&] { return sim_OpenDevice(d); });
}
bbStatus bbOpenDeviceBySerialNumber(int* d, int serial) {
    return call("OpenDeviceBySerialNumber", text(serial), [&] { return sim_OpenDeviceBySerialNumber(d, serial); });
}
bbStatus bbCloseDevice(int d) {
    return call("CloseDevice", "", [&] { return sim_CloseDevice(d); });
}
bbStatus bbGetSerialNumber(int d, uint32_t* serial) {
    return call("GetSerialNumber", "", [&] { return sim_GetSerialNumber(d, serial); });
}
bbStatus bbGetDeviceType(int d, int* type) {
    return call("GetDeviceType", "", [&] { return sim_GetDeviceType(d, type); });
}
bbStatus bbConfigureIO(int d, uint32_t port1, uint32_t port2) {
    return call("ConfigureIO", text(port1, port2), [&] { return sim_ConfigureIO(d, port1, port2); });
}
bbStatus bbConfigureIQDataType(int d, bbDataType type) {
    return call("ConfigureIQDataType", text((int)type), [&] { return sim_ConfigureIQDataType(d, type); });
}
bbStatus bbConfigureIQCenter(int d, double hz) {
    return call("ConfigureIQCenter", text(hz), [&] { return sim_ConfigureIQCenter(d, hz); });
}
bbStatus bbConfigureRefLevel(int d, double dbm) {
    return call("ConfigureRefLevel", text(dbm), [&] { return sim_ConfigureRefLevel(d, dbm); });
}
bbStatus bbConfigureGainAtten(int d, int gain, int atten) {
    return call("ConfigureGainAtten", text(gain, atten), [&] { return sim_ConfigureGainAtten(d, gain, atten); });
}
bbStatus bbConfigureIQ(int d, int decimation, double bandwidth) {
    return call("ConfigureIQ", text(decimation, bandwidth), [&] { return sim_ConfigureIQ(d, decimation, bandwidth); });
}
bbStatus bbInitiate(int d, uint32_t mode, uint32_t flag) {
    return call("Initiate", text(mode, flag), [&] { return sim_Initiate(d, mode, flag); });
}
bbStatus bbAbort(int d) {
    return call("Abort", "", [&] { return sim_Abort(d); });
}
bbStatus bbQueryIQParameters(int d, double* rate, double* bandwidth) {
    return call("QueryIQParameters", "", [&] { return sim_QueryIQParameters(d, rate, bandwidth); });
}
// Written down only at the start of a stream: the number of calls depends on the time.
bbStatus bbGetIQUnpacked(int d, void* iq, int count, int* triggers, int triggerCount, int purge, int* remaining, int* loss,
                         int* sec, int* nano) {
    const auto f = [&] { return sim_GetIQUnpacked(d, iq, count, triggers, triggerCount, purge, remaining, loss, sec, nano); };
    if (purge) return call("GetIQUnpacked", text(count, triggerCount), f);
    return simFails("WVT_BB_SIM", "GetIQUnpacked later") ? bbInvalidParameterErr : f();
}
const char* bbGetErrorString(bbStatus s) { return sim_GetErrorString(s); }
}
