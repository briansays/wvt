// Operating system layer self-test (docs/design/windows-port-plan.md, Phase 1):
// the path text functions on this system's rules, exclusive create, replace
// over an existing file, binary mode, 64-bit sizes with a sparse 5 GiB file
// that IqFile maps, folders, time conversion and the system description.
// It runs on Linux, macOS and Windows; each system checks its own rules.
#include <cerrno>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <filesystem>
#include <string>
#include <system_error>
#include <vector>

#include "common/os.h"
#include "io/iq_file.h"

namespace fs = std::filesystem;

namespace {
int failures = 0;

// A UTF-8 path for std::filesystem (u8path is deprecated in C++20).
fs::path toPath(const std::string& s) {
#ifdef _WIN32
    return fs::path(os::widen(s));
#else
    return fs::path(s);
#endif
}

void check(bool ok, const std::string& what) {
    printf("  [%s] %s\n", ok ? " ok " : "FAIL", what.c_str());
    if (!ok) ++failures;
}

void same(const std::string& got, const std::string& want, const std::string& what) {
    check(got == want, what + ": '" + got + "'" + (got == want ? "" : " (want '" + want + "')"));
}

std::string readAll(const std::string& path) {
    std::string out;
    FILE* f = os::openFile(path, "rb");
    if (!f) return out;
    char buf[4096];
    for (size_t n; (n = fread(buf, 1, sizeof buf, f)) > 0;) out.append(buf, n);
    fclose(f);
    return out;
}

void pathText() {
    printf("path text\n");
    same(os::baseName("a/b.txt"), "b.txt", "baseName a/b.txt");
    same(os::baseName("b.txt"), "b.txt", "baseName b.txt");
    same(os::baseName("a/"), "", "baseName a/");
    same(os::dirName("a/b"), "a", "dirName a/b");
    same(os::dirName("/a"), "/", "dirName /a");
    same(os::dirName("b"), ".", "dirName b");
    same(os::dirPart("b"), "", "dirPart b");
    same(os::dirName("/"), "/", "dirName /");
    same(os::joinPath("a", "b"), std::string("a") + os::kSep + "b", "joinPath a b");
    same(os::joinPath("a/", "b"), "a/b", "joinPath a/ b");
    same(os::joinPath("", "b"), "b", "joinPath '' b");
    same(os::joinPath("/x/y", "z"), "/x/y/z", "joinPath keeps the '/' of the folder");
    check(os::isAbsolute("/x"), "/x is absolute");
    check(!os::isAbsolute("x/y"), "x/y is relative");
    check(!os::isAbsolute(""), "'' is relative");
    check(os::isRoot("/") && !os::isRoot("/a"), "isRoot /");
    same(os::trimSeps("/a/b//"), "/a/b", "trimSeps /a/b//");
    same(os::pathBelow("/d/a/b.cf32", "/d"), "a/b.cf32", "pathBelow /d/a/b.cf32 /d");
    same(os::pathBelow("/d/a/b.cf32", "/d/"), "a/b.cf32", "pathBelow with a separator at the end of the folder");
    same(os::pathBelow("/dx/b.cf32", "/d"), "", "pathBelow: /dx is not below /d");
    same(os::pathBelow("/d", "/d"), "", "pathBelow: the folder itself");
    same(os::pathBelow("/b.cf32", "/"), "b.cf32", "pathBelow the root");
    same(os::pathBelow("./b.cf32", "."), "b.cf32", "pathBelow .");
    same(os::trimSeps("/"), "/", "trimSeps / keeps the root");
#ifdef _WIN32
    same(os::baseName("C:\\a\\b.txt"), "b.txt", "baseName C:\\a\\b.txt");
    same(os::baseName("C:b.txt"), "b.txt", "baseName C:b.txt");
    same(os::dirName("C:\\a\\b"), "C:\\a", "dirName C:\\a\\b");
    same(os::dirName("C:\\a"), "C:\\", "dirName C:\\a");
    same(os::dirName("C:/a"), "C:/", "dirName C:/a");
    same(os::dirName("\\\\srv\\share\\x"), "\\\\srv\\share\\", "dirName \\\\srv\\share\\x");
    same(os::joinPath("C:\\a", "b"), "C:\\a\\b", "joinPath C:\\a b");
    same(os::joinPath("C:", "b"), "C:b", "joinPath C: b");
    check(os::isAbsolute("C:\\x") && os::isAbsolute("C:/x") && os::isAbsolute("\\\\srv\\share"), "drive and UNC paths are absolute");
    check(!os::isAbsolute("C:x"), "C:x is relative");
    check(os::isRoot("C:\\") && os::isRoot("C:/") && !os::isRoot("C:\\a"), "isRoot C:\\");
    same(os::trimSeps("C:\\a\\"), "C:\\a", "trimSeps C:\\a\\");
    same(os::trimSeps("C:\\"), "C:\\", "trimSeps C:\\ keeps the root");
    same(os::pathBelow("C:\\Data/a\\b.cf32", "c:/data\\"), "a\\b.cf32", "pathBelow: '/' and '\\' are the same, no case");
    same(os::pathBelow("C:\\b.cf32", "C:\\"), "b.cf32", "pathBelow the root C:\\");
#else
    same(os::baseName("a\\b"), "a\\b", "'\\' is part of a name");
    same(os::dirName("a\\b"), ".", "'\\' is not a separator");
#endif
    const std::string cwd = os::currentDir();
    check(!cwd.empty() && os::isAbsolute(cwd), "currentDir is absolute: " + cwd);
    same(os::absolutePath("x"), os::joinPath(cwd, "x"), "absolutePath x");
    same(os::absolutePath("/x"), "/x", "absolutePath /x");
}

void folders() {
    printf("folders\n");
    const std::string tmp = os::tempDir();
    check(!tmp.empty() && os::stat(tmp).dir, "tempDir is a folder: " + tmp);
    check(!os::isSep(tmp.back()) || os::isRoot(tmp), "tempDir has no separator at the end");
    const std::string cfg = os::userConfigDir();
#ifdef _WIN32
    check(os::baseName(cfg) == "wvt" && cfg.find("AppData") != std::string::npos, "userConfigDir: " + cfg);
#else
    check(cfg.size() >= 12 && cfg.compare(cfg.size() - 12, 12, "/.config/wvt") == 0, "userConfigDir: " + cfg);
#endif
    const std::string exe = os::executablePath();
    check(!exe.empty() && os::stat(exe).regular, "executablePath: " + exe);
    check(os::baseName(exe).rfind("os_check", 0) == 0, "executablePath names this program");
}

void files(const std::string& dir) {
    printf("files in %s\n", dir.c_str());
    check(os::makeDir(dir), "makeDir");
    check(!os::makeDir(dir) && errno == EEXIST, "makeDir again: EEXIST");
    const os::FileInfo di = os::stat(dir);
    check(di.exists && di.dir && !di.regular, "stat of a folder");

    const std::string a = os::joinPath(dir, "a.bin");
    int fd = os::createNew(a);
    check(fd >= 0, "createNew a new file");
    // Bytes that text mode changes on Windows: LF, CR LF and Ctrl+Z.
    const char bin[] = {'x', '\n', '\r', '\n', 0x1a, 0, 'y'};
    check(fd >= 0 && os::writeAll(fd, bin, sizeof bin), "writeAll");
    check(fd >= 0 && os::closeFd(fd) == 0, "closeFd");
    check(readAll(a) == std::string(bin, sizeof bin), "binary mode: the bytes are the same");
    const os::FileInfo fi = os::stat(a);
    check(fi.exists && fi.regular && fi.size == (int64_t)sizeof bin, "stat size " + std::to_string(fi.size));
    fd = os::createNew(a);
    check(fd < 0 && errno == EEXIST, "createNew on an existing file: EEXIST");
    if (fd >= 0) os::closeFd(fd);
    // writeAt: a header rewritten in place while samples are appended (BLUE, issue #133).
    {
        const std::string w = os::joinPath(dir, "w.bin");
        const int wfd = os::createNew(w);
        const bool ok = wfd >= 0 && os::writeAll(wfd, "abcdef", 6) && os::writeAt(wfd, 0, "XY", 2) && os::writeAll(wfd, "gh", 2) &&
                        os::writeAt(wfd, 7, "Z", 1) && os::writeAll(wfd, "ij", 2);
        if (wfd >= 0) os::closeFd(wfd);
        check(ok && readAll(w) == "XYcdefgZij", "writeAt writes in place and leaves the position at the end: " + readAll(w));
        os::removeFile(w);
    }
    check(os::exists(a) && !os::exists(os::joinPath(dir, "none")), "exists");
    check(os::sameFile(a, os::joinPath(os::joinPath(dir, "."), "a.bin")), "sameFile through '.'");

    const std::string b = os::joinPath(dir, "b.txt");
    FILE* f = os::openNewFile(b);
    check(f && fputs("old", f) >= 0 && fclose(f) == 0, "openNewFile");
    check(!os::openNewFile(b) && errno == EEXIST, "openNewFile on an existing file: EEXIST");
    check(!os::sameFile(a, b), "sameFile of two files: false");

    // The safe metadata update: write a temporary file, then replace.
    const std::string t = b + ".tmp";
    f = os::openFile(t, "wb");
    check(f && fputs("new", f) >= 0 && fclose(f) == 0, "openFile wb");
    check(os::replaceFile(t, b), "replaceFile over an existing file");
    same(readAll(b), "new", "the replaced file has the new text");
    check(!os::exists(t), "the temporary file is gone");

    std::vector<std::string> names;
    check(os::listDir(dir, names) && names.size() == 2, "listDir: " + std::to_string(names.size()) + " names");
    check(os::freeBytes(dir) > 0, "freeBytes " + std::to_string(os::freeBytes(dir)));
    check(os::removeFile(a) && !os::exists(a), "removeFile");
    check(!os::removeFile(a) && errno == ENOENT, "removeFile again: ENOENT");
}

// A sparse 5 GiB file: the 64-bit size, and the memory map past 4 GiB.
void largeFile(const std::string& dir) {
    printf("large file\n");
    const std::string p = os::joinPath(dir, "large.cf32");
    std::error_code ec;
    {
        FILE* f = os::openNewFile(p);
        if (f) fclose(f);
    }
    const uint64_t size = 5ull << 30;
    fs::resize_file(toPath(p), size, ec);
    if (ec) {
        printf("  [skip] cannot make a 5 GiB file here: %s\n", ec.message().c_str());
        os::removeFile(p);
        return;
    }
    const os::FileInfo fi = os::stat(p);
    check(fi.regular && (uint64_t)fi.size == size, "stat of a 5 GiB file: " + std::to_string(fi.size));
    std::string err;
    {
        auto file = IqFile::open(p, err);
        check(file && file->sizeBytes() == size, "IqFile maps a 5 GiB file" + (err.empty() ? "" : ": " + err));
        if (file) {
            FormatParams fp;
            fp.fmt = SampleFormat::CF32;
            check(file->numSamples(fp) == (int64_t)(size / 8), "numSamples past 4 GiB");
            std::complex<float> s[4] = {{1, 1}, {1, 1}, {1, 1}, {1, 1}};
            file->read(fp, file->numSamples(fp) - 2, 4, s);
            check(s[0] == std::complex<float>() && s[1] == std::complex<float>() && s[2] == std::complex<float>(),
                  "read at the end of the file: zeros, and zeros past it");
        }
    }
    check(os::removeFile(p), "removeFile of the large file");
}

void timeAndSystem() {
    printf("time and system\n");
    const time_t t = 1767225600 + 3723;  // 2026-01-01 01:02:03 UTC
    struct tm u{};
    check(os::utcTime(t, u) && u.tm_year == 126 && u.tm_mon == 0 && u.tm_mday == 1 && u.tm_hour == 1 && u.tm_min == 2 &&
              u.tm_sec == 3,
          "utcTime");
    check(os::timeFromUtc(u) == t, "timeFromUtc(utcTime(t)) == t");
    struct tm l{};
    // 2025-12-31 or 2026-01-01, from the time zone of this computer.
    check(os::localTime(t, l) && (l.tm_year == 125 || l.tm_year == 126), "localTime");
    check(os::processId() > 0, "processId " + std::to_string(os::processId()));
    check(os::pageSize() >= 4096, "pageSize " + std::to_string(os::pageSize()));
    const std::string sys = os::systemDescription();
    check(!sys.empty() && sys != "unknown", "systemDescription: " + sys);
}
}  // namespace

int main() {
    pathText();
    folders();
    const std::string dir = os::joinPath(os::tempDir(), "wvt_os_check_" + std::to_string(os::processId()));
    std::error_code ec;
    fs::remove_all(toPath(dir), ec);
    files(dir);
    largeFile(dir);
    timeAndSystem();
    fs::remove_all(toPath(dir), ec);
    printf(failures ? "\n%d FAILED\n" : "\nall passed\n", failures);
    return failures ? 1 : 0;
}
