#pragma once
// The kind of file wvt writes samples to: the recorder, the region export and
// the signal generator's file output all take one (issue #133).
#include <string>

enum class FileContainer : int {
    SigMF = 0,  // .sigmf-data + .sigmf-meta
    Raw,        // bare samples; the name carries the rate and frequency
    Blue,       // a BLUE file (X-Midas, NeXtMidas, REDHAWK): .tmp
    Count
};

// The name in options and the configuration file: "sigmf", "raw", "blue".
inline const char* containerName(FileContainer c) {
    switch (c) {
        case FileContainer::Raw: return "raw";
        case FileContainer::Blue: return "blue";
        default: return "sigmf";
    }
}

// The name shown to people: "SigMF", "raw", "BLUE".
inline const char* containerLabel(FileContainer c) {
    switch (c) {
        case FileContainer::Raw: return "raw";
        case FileContainer::Blue: return "BLUE";
        default: return "SigMF";
    }
}

// The accepted names, "sigmf|raw|blue", in the enum's order (configuration choices).
inline const char* containerChoices() { return "sigmf|raw|blue"; }

// "sigmf", "raw" or "blue" (lower case) -> c. False for anything else.
inline bool parseContainerName(const std::string& s, FileContainer& c) {
    for (int i = 0; i < (int)FileContainer::Count; ++i) {
        if (s == containerName((FileContainer)i)) {
            c = (FileContainer)i;
            return true;
        }
    }
    return false;
}

// How a BLUE file is laid out: type 1000, one stream of samples, or type 2000,
// the same stream in frames of `frame` samples (subsize).
struct BlueOptions {
    bool framed = false;  // type 2000
    int frame = 1024;     // samples per frame (type 2000)
    static constexpr int kMaxFrame = 1 << 24;
    int type() const { return framed ? 2000 : 1000; }
    bool operator==(const BlueOptions&) const = default;
};
