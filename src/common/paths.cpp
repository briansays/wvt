#include "common/paths.h"

#include <algorithm>
#include <vector>

#include "common/os.h"

std::string canonicalPath(const std::string& path) { return os::canonicalPath(path); }

std::string executableDir() {
    const std::string exe = os::executablePath();
    if (exe.empty() || os::lastSep(exe) == std::string::npos) return {};
    return os::dirName(exe);
}

bool isDirectory(const std::string& path) { return os::stat(path).dir; }

bool isRegularFile(const std::string& path) { return os::stat(path).regular; }

std::vector<std::string> listFiles(const std::string& dir, const std::string& prefix, const std::string& suffix) {
    std::vector<std::string> names, out;
    if (!os::listDir(dir, names)) return out;
    for (const std::string& name : names) {
        if (name.size() < prefix.size() + suffix.size()) continue;
        if (name.compare(0, prefix.size(), prefix) != 0) continue;
        if (name.compare(name.size() - suffix.size(), suffix.size(), suffix) != 0) continue;
        if (isRegularFile(os::joinPath(dir, name))) out.push_back(name);
    }
    std::sort(out.begin(), out.end());
    return out;
}
