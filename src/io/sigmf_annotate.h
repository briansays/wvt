#pragma once
// Writes annotations into the .sigmf-meta of a recording (issue #121), for
// the signals of the Analysis window's Detection tab.
#include <string>
#include <vector>

#include "io/iq_file.h"

// "x.sigmf-data" or "x.sigmf-meta" -> "x.sigmf-meta"; empty for other files.
std::string sigmfMetaPath(const std::string& recordingPath);

// In the metadata file `metaPath`: removes the annotations whose
// core:generator is `generator`, adds `add` (their generator is set to
// `generator`), and orders all of them by core:sample_start. Everything else
// in the file stays (other annotations, unknown keys, the order of keys); the
// layout becomes wvt's (two levels indented). Writes through a temporary file
// and a rename. `removed` is the number of annotations removed. False, with
// the file unchanged, when it cannot be read, is not a JSON object, or cannot
// be written.
bool sigmfReplaceAnnotations(const std::string& metaPath, const std::string& generator,
                             const std::vector<SigmfAnnotation>& add, int& removed, std::string& err);
