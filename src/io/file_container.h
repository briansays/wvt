#pragma once
// The kind of file wvt writes samples to: the recorder, the region export and
// the signal generator's file output all take one (issue #133).
#include <string>

enum class FileContainer : int {
    SigMF = 0,  // .sigmf-data + .sigmf-meta
    Raw,        // bare samples; the name carries the rate and frequency
    Count
};

// The name in options and the configuration file: "sigmf", "raw".
inline const char* containerName(FileContainer c) {
    switch (c) {
        case FileContainer::Raw: return "raw";
        default: return "sigmf";
    }
}

// The name shown to people: "SigMF", "raw".
inline const char* containerLabel(FileContainer c) {
    switch (c) {
        case FileContainer::Raw: return "raw";
        default: return "SigMF";
    }
}

// The accepted names, "sigmf|raw", in the enum's order (configuration choices).
inline const char* containerChoices() { return "sigmf|raw"; }

// "sigmf" or "raw" (lower case) -> c. False for anything else.
inline bool parseContainerName(const std::string& s, FileContainer& c) {
    for (int i = 0; i < (int)FileContainer::Count; ++i) {
        if (s == containerName((FileContainer)i)) {
            c = (FileContainer)i;
            return true;
        }
    }
    return false;
}
