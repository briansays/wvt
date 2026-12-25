#pragma once
// In place of src/dsp/dsp.h for the GPU kernels in wvt-rs: what they use of it
// (rust/cpp/gpu_shim.cpp has the function).
#include <functional>

// Runs fn(begin, end) over [0, n) split across hardware threads.
void parallelFor(int n, const std::function<void(int, int)>& fn, int minChunk = 1);
