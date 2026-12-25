#include "common/os.h"

#include <algorithm>
#include <cctype>
#include <cerrno>
#include <climits>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <system_error>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <direct.h>
#include <fcntl.h>
#include <io.h>
#include <process.h>
#include <share.h>
#include <sys/stat.h>
#include <sys/types.h>

#else
#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/utsname.h>
#include <unistd.h>
#ifdef __APPLE__
#include <mach-o/dyld.h>
#endif
#endif

namespace os {

// ---------------------------------------------------------------------------
// Path text
// ---------------------------------------------------------------------------

size_t lastSep(const std::string& p) { return p.find_last_of(kSeps); }

std::string baseName(const std::string& p) {
    const size_t s = lastSep(p);
    std::string b = s == std::string::npos ? p : p.substr(s + 1);
#ifdef _WIN32
    // "C:name" has no separator, but "C:" is not part of the name.
    if (s == std::string::npos && p.size() >= 2 && p[1] == ':' && std::isalpha((unsigned char)p[0])) b = p.substr(2);
#endif
    return b;
}

size_t rootLength(const std::string& p) {
    if (p.empty()) return 0;
#ifdef _WIN32
    // \\server\share\ (or //server/share/)
    if (p.size() >= 2 && isSep(p[0]) && isSep(p[1])) {
        size_t a = p.find_first_of(kSeps, 2);  // after the server
        if (a == std::string::npos) return p.size();
        size_t b = p.find_first_of(kSeps, a + 1);  // after the share
        return b == std::string::npos ? p.size() : b + 1;
    }
    if (p.size() >= 2 && p[1] == ':' && std::isalpha((unsigned char)p[0])) return p.size() >= 3 && isSep(p[2]) ? 3 : 2;
#endif
    return isSep(p[0]) ? 1 : 0;
}

bool isAbsolute(const std::string& p) {
#ifdef _WIN32
    const size_t r = rootLength(p);
    // "C:x" is relative to the current folder of drive C. A path that starts
    // with one separator ("\x") is taken as absolute (on the current drive),
    // so that callers do not put a folder in front of it.
    return r > 0 && !(r == 2 && p[1] == ':');
#else
    return !p.empty() && p[0] == '/';
#endif
}

bool isRoot(const std::string& p) {
    const size_t r = rootLength(p);
    return r > 0 && r == p.size();
}

std::string trimSeps(std::string p) {
    const size_t r = rootLength(p);
    while (p.size() > std::max<size_t>(r, 1) && isSep(p.back())) p.pop_back();
    return p;
}

std::string dirPart(const std::string& p) {
    const size_t s = lastSep(p);
    const size_t r = rootLength(p);
    if (s == std::string::npos) return r == 2 ? p.substr(0, 2) : std::string();
    if (s + 1 <= r) return p.substr(0, r);  // the separator is part of the root: "/a" -> "/"
    return p.substr(0, s);
}

std::string dirName(const std::string& p) {
    std::string d = dirPart(p);
    return d.empty() ? "." : d;
}

std::string joinPath(const std::string& dir, const std::string& name) {
    if (dir.empty()) return name;
    if (isSep(dir.back())) return dir + name;
#ifdef _WIN32
    if (dir.size() == 2 && dir[1] == ':') return dir + name;  // "C:" + "x" = "C:x"
    // The separator that the folder uses last (C:\a/b + c -> C:\a/b/c),
    // '\\' when it has none.
    const size_t s = dir.find_last_of(kSeps);
    const char sep = s == std::string::npos ? '\\' : dir[s];
    return dir + sep + name;
#else
    return dir + '/' + name;
#endif
}

std::string absolutePath(const std::string& p) {
    if (p.empty() || isAbsolute(p)) return p;
#ifdef _WIN32
    if (rootLength(p) == 2) {  // "C:x": the current folder of that drive
        std::wstring w = widen(p);
        DWORD n = GetFullPathNameW(w.c_str(), 0, nullptr, nullptr);
        if (n > 0) {
            std::wstring out(n, L'\0');
            n = GetFullPathNameW(w.c_str(), n, out.data(), nullptr);
            out.resize(n);
            return narrow(out);
        }
        return p;
    }
#endif
    const std::string cwd = currentDir();
    return cwd.empty() ? p : joinPath(cwd, p);
}

// ---------------------------------------------------------------------------
// Windows helpers
// ---------------------------------------------------------------------------
#ifdef _WIN32

std::wstring widen(const std::string& s) {
    if (s.empty()) return {};
    const int n = MultiByteToWideChar(CP_UTF8, 0, s.data(), (int)s.size(), nullptr, 0);
    if (n <= 0) {  // not UTF-8: take it as the ANSI code page
        const int m = MultiByteToWideChar(CP_ACP, 0, s.data(), (int)s.size(), nullptr, 0);
        std::wstring w(m > 0 ? m : 0, L'\0');
        if (m > 0) MultiByteToWideChar(CP_ACP, 0, s.data(), (int)s.size(), w.data(), m);
        return w;
    }
    std::wstring w(n, L'\0');
    MultiByteToWideChar(CP_UTF8, 0, s.data(), (int)s.size(), w.data(), n);
    return w;
}

std::string narrow(const std::wstring& s) {
    if (s.empty()) return {};
    const int n = WideCharToMultiByte(CP_UTF8, 0, s.data(), (int)s.size(), nullptr, 0, nullptr, nullptr);
    std::string o(n > 0 ? n : 0, '\0');
    if (n > 0) WideCharToMultiByte(CP_UTF8, 0, s.data(), (int)s.size(), o.data(), n, nullptr, nullptr);
    return o;
}

std::string narrow(const wchar_t* s) { return s ? narrow(std::wstring(s)) : std::string(); }

void setErrnoFromWin32(unsigned long code) {
    int e = EIO;
    switch (code) {
        case ERROR_SUCCESS: e = 0; break;
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND:
        case ERROR_INVALID_DRIVE:
        case ERROR_BAD_NETPATH:
        case ERROR_BAD_NET_NAME:
        case ERROR_DIRECTORY: e = ENOENT; break;
        case ERROR_ACCESS_DENIED:
        case ERROR_SHARING_VIOLATION:
        case ERROR_LOCK_VIOLATION:
        case ERROR_WRITE_PROTECT:
        case ERROR_USER_MAPPED_FILE: e = EACCES; break;
        case ERROR_FILE_EXISTS:
        case ERROR_ALREADY_EXISTS: e = EEXIST; break;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY: e = ENOMEM; break;
        case ERROR_DISK_FULL:
        case ERROR_HANDLE_DISK_FULL: e = ENOSPC; break;
        case ERROR_INVALID_NAME:
        case ERROR_INVALID_PARAMETER:
        case ERROR_BAD_PATHNAME: e = EINVAL; break;
        case ERROR_FILENAME_EXCED_RANGE: e = ENAMETOOLONG; break;
        case ERROR_DIR_NOT_EMPTY: e = ENOTEMPTY; break;
        case ERROR_NOT_SAME_DEVICE: e = EXDEV; break;
        case ERROR_TOO_MANY_OPEN_FILES: e = EMFILE; break;
        case ERROR_BROKEN_PIPE: e = EPIPE; break;
        default: break;
    }
    errno = e;
}

namespace {
// Opens a path for its attributes only (also a folder).
HANDLE openForInfo(const std::string& p) {
    return CreateFileW(widen(p).c_str(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr,
                       OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr);
}
}  // namespace

#endif  // _WIN32

// ---------------------------------------------------------------------------
// Folders
// ---------------------------------------------------------------------------

std::string currentDir() {
#ifdef _WIN32
    wchar_t* w = _wgetcwd(nullptr, 0);
    if (!w) return {};
    std::string s = narrow(w);
    free(w);
    return s;
#else
    char buf[PATH_MAX];
    return getcwd(buf, sizeof buf) ? std::string(buf) : std::string();
#endif
}

std::string homeDir() {
    if (const char* h = getenv("HOME"); h && *h) return h;  // NOLINT(concurrency-mt-unsafe)
#ifdef _WIN32
    if (const wchar_t* u = _wgetenv(L"USERPROFILE"); u && *u) return narrow(u);
    const wchar_t* d = _wgetenv(L"HOMEDRIVE");
    const wchar_t* p = _wgetenv(L"HOMEPATH");
    if (d && p) return narrow(std::wstring(d) + p);
#endif
    return {};
}

std::string tempDir() {
#ifdef _WIN32
    wchar_t buf[MAX_PATH + 2];
    const DWORD n = GetTempPathW(MAX_PATH + 1, buf);
    std::string d = n > 0 && n <= MAX_PATH + 1 ? narrow(std::wstring(buf, n)) : std::string("C:\\Windows\\Temp");
#else
    const char* e = getenv("TMPDIR");  // NOLINT(concurrency-mt-unsafe)
    std::string d = e && *e ? e : "/tmp";
#endif
    return trimSeps(d);
}

std::string userConfigDir() {
#ifdef _WIN32
    if (const wchar_t* a = _wgetenv(L"APPDATA"); a && *a) return joinPath(narrow(a), "wvt");
    const std::string h = homeDir();
    return h.empty() ? std::string("wvt") : joinPath(joinPath(joinPath(h, "AppData"), "Roaming"), "wvt");
#else
    const std::string h = homeDir();
    return h.empty() ? std::string("~/.config/wvt") : h + "/.config/wvt";
#endif
}

std::string executablePath() {
    std::string exe;
#ifdef _WIN32
    std::wstring buf(MAX_PATH, L'\0');
    for (;;) {
        const DWORD n = GetModuleFileNameW(nullptr, buf.data(), (DWORD)buf.size());
        if (n == 0) return {};
        if (n < buf.size()) {
            buf.resize(n);
            break;
        }
        buf.resize(buf.size() * 2);
        if (buf.size() > 32768) return {};
    }
    exe = narrow(buf);
#elif defined(__APPLE__)
    uint32_t size = 0;
    _NSGetExecutablePath(nullptr, &size);  // gets the size
    std::vector<char> buf(size + 1, '\0');
    if (_NSGetExecutablePath(buf.data(), &size) == 0) exe = buf.data();
#else
    char buf[PATH_MAX];
    const ssize_t n = readlink("/proc/self/exe", buf, sizeof buf - 1);
    if (n > 0) exe.assign(buf, (size_t)n);
#endif
    return exe.empty() ? exe : canonicalPath(exe);
}

std::string canonicalPath(const std::string& p) {
#ifdef _WIN32
    std::error_code ec;
    const auto c = std::filesystem::canonical(std::filesystem::path(widen(p)), ec);
    if (ec) return p;
    std::wstring w = c.wstring();
    // canonical() can give the \\?\ form; the short form is easier to read.
    if (w.rfind(L"\\\\?\\", 0) == 0 && w.size() > 6 && w[5] == L':') w = w.substr(4);
    return narrow(w);
#else
    char buf[PATH_MAX];
    if (realpath(p.c_str(), buf)) return buf;
    return p;
#endif
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

FileInfo stat(const std::string& p) {
    FileInfo fi;
    if (p.empty()) {
        errno = ENOENT;
        return fi;
    }
#ifdef _WIN32
    // _wstat64 does not accept a separator at the end, except for a root.
    struct _stat64 st{};
    if (_wstat64(widen(isRoot(p) ? p : trimSeps(p)).c_str(), &st) != 0) return fi;
    fi.exists = true;
    fi.dir = (st.st_mode & _S_IFMT) == _S_IFDIR;
    fi.regular = (st.st_mode & _S_IFMT) == _S_IFREG;
    fi.size = (int64_t)st.st_size;
#else
    struct ::stat st{};
    if (::stat(p.c_str(), &st) != 0) return fi;
    fi.exists = true;
    fi.dir = S_ISDIR(st.st_mode);
    fi.regular = S_ISREG(st.st_mode);
    fi.size = (int64_t)st.st_size;
#endif
    return fi;
}

bool exists(const std::string& p) {
    if (p.empty()) return false;
#ifdef _WIN32
    return _waccess(widen(p).c_str(), 0) == 0;
#else
    return access(p.c_str(), F_OK) == 0;
#endif
}

bool isExecutable(const std::string& p) {
#ifdef _WIN32
    const FileInfo fi = stat(p);
    return fi.exists && fi.regular;
#else
    return !p.empty() && access(p.c_str(), X_OK) == 0;
#endif
}

bool sameFile(const std::string& a, const std::string& b) {
#ifdef _WIN32
    HANDLE ha = openForInfo(a);
    if (ha == INVALID_HANDLE_VALUE) return false;
    HANDLE hb = openForInfo(b);
    if (hb == INVALID_HANDLE_VALUE) {
        CloseHandle(ha);
        return false;
    }
    BY_HANDLE_FILE_INFORMATION ia{}, ib{};
    const bool ok = GetFileInformationByHandle(ha, &ia) && GetFileInformationByHandle(hb, &ib);
    CloseHandle(ha);
    CloseHandle(hb);
    return ok && ia.dwVolumeSerialNumber == ib.dwVolumeSerialNumber && ia.nFileIndexHigh == ib.nFileIndexHigh &&
           ia.nFileIndexLow == ib.nFileIndexLow;
#else
    struct ::stat sa{}, sb{};
    return ::stat(a.c_str(), &sa) == 0 && ::stat(b.c_str(), &sb) == 0 && sa.st_dev == sb.st_dev && sa.st_ino == sb.st_ino;
#endif
}

int64_t freeBytes(const std::string& dir) {
#ifdef _WIN32
    ULARGE_INTEGER avail{};
    if (!GetDiskFreeSpaceExW(widen(dir).c_str(), &avail, nullptr, nullptr)) {
        setErrnoFromWin32(GetLastError());
        return -1;
    }
    return avail.QuadPart > (ULONGLONG)INT64_MAX ? INT64_MAX : (int64_t)avail.QuadPart;
#else
    struct statvfs v{};
    if (statvfs(dir.c_str(), &v) != 0) return -1;
    return (int64_t)v.f_bavail * (int64_t)v.f_frsize;
#endif
}

bool listDir(const std::string& dir, std::vector<std::string>& names) {
    names.clear();
#ifdef _WIN32
    WIN32_FIND_DATAW fd{};
    HANDLE h = FindFirstFileExW(widen(joinPath(dir, "*")).c_str(), FindExInfoBasic, &fd, FindExSearchNameMatch, nullptr,
                                FIND_FIRST_EX_LARGE_FETCH);
    if (h == INVALID_HANDLE_VALUE) {
        const DWORD e = GetLastError();
        if (e == ERROR_FILE_NOT_FOUND) return true;  // an empty drive root
        setErrnoFromWin32(e);
        return false;
    }
    do {
        const std::string n = narrow(fd.cFileName);
        if (n != "." && n != "..") names.push_back(n);
    } while (FindNextFileW(h, &fd));
    FindClose(h);
    return true;
#else
    DIR* d = opendir(dir.c_str());
    if (!d) return false;
    // readdir is safe here: this DIR is not shared with another thread (POSIX
    // deprecates readdir_r).
    while (const dirent* e = readdir(d)) {  // NOLINT(concurrency-mt-unsafe)
        const std::string n = e->d_name;
        if (n != "." && n != "..") names.push_back(n);
    }
    closedir(d);
    return true;
#endif
}

bool makeDir(const std::string& p) {
#ifdef _WIN32
    return _wmkdir(widen(p).c_str()) == 0;
#else
    return mkdir(p.c_str(), 0755) == 0;
#endif
}

int createNew(const std::string& p) {
#ifdef _WIN32
    int fd = -1;
    const errno_t e = _wsopen_s(&fd, widen(p).c_str(), _O_WRONLY | _O_CREAT | _O_EXCL | _O_BINARY | _O_NOINHERIT,
                                _SH_DENYNO, _S_IREAD | _S_IWRITE);
    if (e != 0) {
        errno = e;
        return -1;
    }
    return fd;
#else
    return ::open(p.c_str(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0644);
#endif
}

FILE* openNewFile(const std::string& p) {
    const int fd = createNew(p);
    if (fd < 0) return nullptr;
#ifdef _WIN32
    FILE* f = _fdopen(fd, "wb");
#else
    FILE* f = fdopen(fd, "wb");
#endif
    if (!f) {
        const int e = errno;
        closeFd(fd);
        errno = e;
    }
    return f;
}

bool writeAll(int fd, const void* data, size_t n) {
    const char* p = static_cast<const char*>(data);
    while (n > 0) {
#ifdef _WIN32
        const unsigned int chunk = (unsigned int)std::min<size_t>(n, (size_t)1 << 30);
        const int r = _write(fd, p, chunk);
#else
        const ssize_t r = ::write(fd, p, n);
#endif
        if (r < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        if (r == 0) {
            errno = EIO;
            return false;
        }
        p += r;
        n -= (size_t)r;
    }
    return true;
}

bool writeAt(int fd, uint64_t offset, const void* data, size_t n) {
#ifdef _WIN32
    const __int64 pos = _lseeki64(fd, 0, SEEK_CUR);
    if (pos < 0 || _lseeki64(fd, (__int64)offset, SEEK_SET) < 0) return false;
    const bool ok = writeAll(fd, data, n);
    const int e = errno;
    if (_lseeki64(fd, pos, SEEK_SET) < 0) return false;
    errno = e;
    return ok;
#else
    const char* p = static_cast<const char*>(data);
    while (n > 0) {
        const ssize_t r = ::pwrite(fd, p, n, (off_t)offset);
        if (r < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        if (r == 0) {
            errno = EIO;
            return false;
        }
        p += r;
        n -= (size_t)r;
        offset += (uint64_t)r;
    }
    return true;
#endif
}

int closeFd(int fd) {
#ifdef _WIN32
    return _close(fd);
#else
    return ::close(fd);
#endif
}

FILE* openFile(const std::string& p, const char* mode) {
#ifdef _WIN32
    return _wfopen(widen(p).c_str(), widen(mode).c_str());
#else
    return fopen(p.c_str(), mode);
#endif
}

bool removeFile(const std::string& p) {
#ifdef _WIN32
    return _wunlink(widen(p).c_str()) == 0;
#else
    return unlink(p.c_str()) == 0;
#endif
}

bool removeDir(const std::string& p) {
#ifdef _WIN32
    return _wrmdir(widen(p).c_str()) == 0;
#else
    return rmdir(p.c_str()) == 0;
#endif
}

bool removeTree(const std::string& p) {
    std::error_code ec;
#ifdef _WIN32
    std::filesystem::remove_all(std::filesystem::path(widen(p)), ec);
#else
    std::filesystem::remove_all(std::filesystem::path(p), ec);
#endif
    return !ec;
}

std::string makeTempDir(const std::string& prefix) {
#ifdef _WIN32
    // GetTickCount64, the process ID and a counter make the name; _wmkdir
    // fails with EEXIST if another program has it, then the next one is tried.
    static unsigned counter = 0;
    for (int i = 0; i < 100; ++i) {
        const unsigned long long n = GetTickCount64() * 1000003ull + (unsigned)processId() * 7919u + ++counter;
        const std::string d = joinPath(tempDir(), prefix + std::to_string(n % 100000000ull));
        if (makeDir(d)) return d;
        if (errno != EEXIST) return {};
    }
    errno = EEXIST;
    return {};
#else
    std::string t = tempDir() + "/" + prefix + "XXXXXX";
    std::vector<char> buf(t.begin(), t.end());
    buf.push_back('\0');
    return mkdtemp(buf.data()) ? std::string(buf.data()) : std::string();
#endif
}

std::string pathBelow(const std::string& path, const std::string& dir) {
    const std::string d = trimSeps(dir);
    if (d.empty()) return {};
    // A root ("/", "C:\") ends with its separator; another folder must have one next.
    const bool root = isSep(d.back());
    const size_t n = d.size();
    if (path.size() <= n || (!root && !isSep(path[n]))) return {};
    for (size_t i = 0; i < n; ++i) {
        const char a = path[i], b = d[i];
#ifdef _WIN32
        if (isSep(a) && isSep(b)) continue;
        if (std::tolower((unsigned char)a) != std::tolower((unsigned char)b)) return {};
#else
        if (a != b) return {};
#endif
    }
    size_t at = n;
    while (at < path.size() && isSep(path[at])) ++at;
    return path.substr(at);
}

bool replaceFile(const std::string& from, const std::string& to) {
#ifdef _WIN32
    if (MoveFileExW(widen(from).c_str(), widen(to).c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH))
        return true;
    setErrnoFromWin32(GetLastError());
    return false;
#else
    return rename(from.c_str(), to.c_str()) == 0;
#endif
}

// ---------------------------------------------------------------------------
// Time, process and terminal
// ---------------------------------------------------------------------------

bool localTime(time_t t, struct tm& out) {
#ifdef _WIN32
    return localtime_s(&out, &t) == 0;
#else
    return localtime_r(&t, &out) != nullptr;
#endif
}

bool utcTime(time_t t, struct tm& out) {
#ifdef _WIN32
    return gmtime_s(&out, &t) == 0;
#else
    return gmtime_r(&t, &out) != nullptr;
#endif
}

time_t timeFromUtc(struct tm& tm) {
#ifdef _WIN32
    return _mkgmtime(&tm);
#else
    return timegm(&tm);
#endif
}

int processId() {
#ifdef _WIN32
    return _getpid();
#else
    return (int)getpid();
#endif
}

size_t pageSize() {
#ifdef _WIN32
    SYSTEM_INFO si{};
    GetSystemInfo(&si);
    return si.dwPageSize;
#else
    const long n = sysconf(_SC_PAGESIZE);
    return n > 0 ? (size_t)n : 4096;
#endif
}

std::string systemDescription() {
#ifdef _WIN32
    // GetVersionEx gives 6.2 to programs without a manifest entry; RtlGetVersion
    // gives the real version.
    std::string ver = "Windows";
    using RtlGetVersionFn = LONG(WINAPI*)(OSVERSIONINFOW*);
    if (HMODULE nt = GetModuleHandleW(L"ntdll.dll")) {
        auto fn = reinterpret_cast<RtlGetVersionFn>(reinterpret_cast<void*>(GetProcAddress(nt, "RtlGetVersion")));
        OSVERSIONINFOW vi{};
        vi.dwOSVersionInfoSize = sizeof vi;
        if (fn && fn(&vi) == 0)
            ver += " " + std::to_string(vi.dwMajorVersion) + "." + std::to_string(vi.dwMinorVersion) + "." +
                   std::to_string(vi.dwBuildNumber);
    }
    SYSTEM_INFO si{};
    GetNativeSystemInfo(&si);
    switch (si.wProcessorArchitecture) {
        case PROCESSOR_ARCHITECTURE_AMD64: ver += " x86_64"; break;
        case PROCESSOR_ARCHITECTURE_ARM64: ver += " arm64"; break;
        case PROCESSOR_ARCHITECTURE_INTEL: ver += " x86"; break;
        default: break;
    }
    return ver;
#else
    struct utsname u{};
    if (uname(&u) != 0) return "unknown";
    return std::string(u.sysname) + " " + u.release + " " + u.machine;
#endif
}

bool stdinIsTerminal() {
#ifdef _WIN32
    return _isatty(_fileno(stdin)) != 0;
#else
    return isatty(STDIN_FILENO) != 0;
#endif
}

void setEnv(const std::string& name, const std::string& value) {
#ifdef _WIN32
    _putenv_s(name.c_str(), value.c_str());
#else
    setenv(name.c_str(), value.c_str(), 1);  // NOLINT(concurrency-mt-unsafe)
#endif
}

void unsetEnv(const std::string& name) {
#ifdef _WIN32
    _putenv_s(name.c_str(), "");  // an empty value removes the variable
#else
    unsetenv(name.c_str());  // NOLINT(concurrency-mt-unsafe)
#endif
}

namespace {
volatile std::sig_atomic_t* g_flag = nullptr;
#ifdef _WIN32
bool g_terminateToo = false;
BOOL WINAPI consoleHandler(DWORD type) {
    switch (type) {
        case CTRL_C_EVENT:
        case CTRL_BREAK_EVENT:
            if (g_flag) *g_flag = 1;
            return TRUE;
        case CTRL_CLOSE_EVENT:
        case CTRL_LOGOFF_EVENT:
        case CTRL_SHUTDOWN_EVENT:
            if (!g_flag || !g_terminateToo) return FALSE;
            *g_flag = 1;
            // Windows ends the program when this returns. The main thread
            // returns from main() first in most cases, and that ends the
            // program with this thread.
            Sleep(4000);
            return TRUE;
        default: return FALSE;
    }
}
#else
void onSignal(int) {
    if (g_flag) *g_flag = 1;
}
#endif
}  // namespace

void catchInterrupt(volatile std::sig_atomic_t& flag, bool terminateToo) {
    g_flag = &flag;
#ifdef _WIN32
    g_terminateToo = g_terminateToo || terminateToo;
    static bool installed = false;
    if (!installed) installed = SetConsoleCtrlHandler(consoleHandler, TRUE) != 0;
#else
    signal(SIGINT, onSignal);
    if (terminateToo) signal(SIGTERM, onSignal);
#endif
}

void initConsole() {
#ifdef _WIN32
    SetConsoleOutputCP(CP_UTF8);
    for (DWORD id : {STD_OUTPUT_HANDLE, STD_ERROR_HANDLE}) {
        HANDLE h = GetStdHandle(id);
        DWORD mode = 0;
        if (h != INVALID_HANDLE_VALUE && GetConsoleMode(h, &mode))
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
    }
#endif
}

void releaseOwnConsole() {
#ifdef _WIN32
    DWORD ids[2];
    // 1: only wvt uses this console, so Explorer (or a shortcut) made it.
    if (GetConsoleWindow() && GetConsoleProcessList(ids, 2) == 1) FreeConsole();
#endif
}

float displayScale() {
#ifdef _WIN32
    // GetDpiForSystem (Windows 10 1607) through GetProcAddress, so that wvt
    // still starts on older systems. It gives 96 unless the program is DPI
    // aware (the manifest, rust/package/windows/wvt.manifest).
    using Fn = UINT(WINAPI*)();
    if (HMODULE u = GetModuleHandleW(L"user32.dll"))
        if (auto fn = reinterpret_cast<Fn>(reinterpret_cast<void*>(GetProcAddress(u, "GetDpiForSystem"))))
            if (const UINT dpi = fn(); dpi >= 96) return (float)dpi / 96.f;
    return 1.f;
#else
    return 1.f;
#endif
}

bool stdoutIsTerminal() {
#ifdef _WIN32
    return _isatty(_fileno(stdout)) != 0;
#else
    return isatty(STDOUT_FILENO) != 0;
#endif
}

}  // namespace os
