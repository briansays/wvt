#pragma once
// In place of src/common/progress.h for the GPU kernels in wvt-rs: the work done goes to Rust.
#include <cstdint>

class Progress {
public:
    using Add = void (*)(void* ctx, int64_t n);
    Progress(void* ctx, Add add) : ctx_(ctx), add_(add) {}
    void add(int64_t n) { add_(ctx_, n); }

private:
    void* ctx_;
    Add add_;
};
