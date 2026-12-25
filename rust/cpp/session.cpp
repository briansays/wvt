// io/session.h on the Rust module wvt-io::session.
#include "io/session.h"

#include "wvt_rust.h"

using rust::Op;

std::string defaultSessionPath(const std::string& recordingPath) { return rust::get<std::string>(Op::SessionPath, recordingPath); }
bool isSessionFile(const std::string& path) { return rust::get<bool>(Op::IsSession, path); }
std::string sessionToJson(const Session& s) { return rust::get<std::string>(Op::SessionToJson, s); }
bool sessionFromJson(const std::string& text, const std::string& sessionPath, Session& s, std::string& err) {
    return rust::call(Op::SessionFromJson, &s, err, text, sessionPath);
}
bool saveSession(const std::string& path, const Session& s, bool overwrite, std::string& err) {
    return rust::call<int>(Op::SessionSave, nullptr, err, path, s, overwrite);
}
bool loadSession(const std::string& path, Session& s, std::string& err) { return rust::call(Op::SessionLoad, &s, err, path); }
std::string sessionRecording(const Session& s) { return rust::get<std::string>(Op::SessionRecording, s); }
