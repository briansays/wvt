#pragma once
// The environment and the log of the simulated radio libraries.
#include <cstdio>
#include <cstdlib>
#include <mutex>
#include <string>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

inline std::string simEnv(const std::string& name) {
#ifdef _WIN32
    // Not getenv: the C runtime keeps a copy, and does not see what Rust sets.
    char b[1024];
    const DWORD n = GetEnvironmentVariableA(name.c_str(), b, sizeof b);
    return n < sizeof b ? std::string(b, n) : std::string();
#else
    const char* e = getenv(name.c_str());
    return e ? e : "";
#endif
}

// <sim>_FAIL names the function that fails.
inline bool simFails(const std::string& sim, const char* name) { return simEnv(sim + "_FAIL") == name; }

// Adds a call to the file <sim>_LOG.
inline void simLog(const std::string& sim, const char* name, const std::string& args, int result) {
    static std::mutex m;
    const std::string path = simEnv(sim + "_LOG");
    if (path.empty()) return;
    std::lock_guard<std::mutex> lk(m);
    if (FILE* f = fopen(path.c_str(), "ab")) {
        fprintf(f, "%s(%s) = %d\n", name, args.c_str(), result);
        fclose(f);
    }
}

inline std::string simNumber(double v) {
    char s[40];
    snprintf(s, sizeof s, "%.17g", v);
    return s;
}

#ifdef _WIN32
// For the simulators of tools/, which are included after this.
inline const char* simGetenv(const char* name) {
    thread_local std::string s;
    s = simEnv(name);
    return s.empty() ? nullptr : s.c_str();
}
#define getenv simGetenv
#endif
