// io/sigmf_annotate.h on the Rust module wvt-io::sigmf_annotate.
#include "io/sigmf_annotate.h"

#include "wvt_rust.h"

using rust::Op;

std::string sigmfMetaPath(const std::string& recordingPath) { return rust::get<std::string>(Op::SigmfMetaPath, recordingPath); }

bool sigmfReplaceAnnotations(const std::string& metaPath, const std::string& generator, const std::vector<SigmfAnnotation>& add,
                             int& removed, std::string& err) {
    removed = 0;
    return rust::call(Op::SigmfReplace, &removed, err, metaPath, generator, add);
}
