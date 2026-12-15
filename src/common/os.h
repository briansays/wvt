#pragma once
// The operating system layer (docs/design/windows-port-plan.md, Phase 1).
// Code outside this file and the platform window files uses these functions,
// not <unistd.h>, <sys/stat.h>, <fcntl.h> or <windows.h>.
//
// All paths are UTF-8. On Windows the functions convert them to UTF-16 for
// the wide Win32 and CRT calls. A function that fails sets errno, so the
// callers keep their errnoText(errno) messages; on Windows the Win32 error
// is mapped to the nearest errno value.
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <ctime>
#include <string>
#include <vector>

// The folders of userConfigDir() and tempDir() as the help text shows them.
// Macros, so that they join other string literals.
#ifdef _WIN32
#define WVT_USER_CONFIG_TEXT "%APPDATA%\\wvt"
#define WVT_TEMP_TEXT "%TEMP%"
#define WVT_ABSOLUTE_HINT "start it with a drive (C:\\), \\\\server, / or ~/"
#else
#define WVT_USER_CONFIG_TEXT "~/.config/wvt"
#define WVT_TEMP_TEXT "$TMPDIR, then /tmp"
#define WVT_ABSOLUTE_HINT "start it with / or ~/"
#endif

namespace os {

// ---------------------------------------------------------------------------
// Path text. On Windows both '/' and '\' are separators; on Linux and macOS
// only '/' is (a '\' is a legal file name character there).
// ---------------------------------------------------------------------------
#ifdef _WIN32
inline constexpr const char* kSeps = "/\\";
inline constexpr char kSep = '\\';
#else
inline constexpr const char* kSeps = "/";
inline constexpr char kSep = '/';
#endif

inline bool isSep(char c) {
#ifdef _WIN32
    return c == '/' || c == '\\';
#else
    return c == '/';
#endif
}

// The position of the last separator, or npos.
size_t lastSep(const std::string& p);
// The part after the last separator ("a/b.txt" -> "b.txt", "b" -> "b").
std::string baseName(const std::string& p);
// The folder part, without the separator at the end. "a/b" -> "a",
// "/a" -> "/", "b" -> ".", "C:\a" -> "C:\", "C:a" -> "C:".
std::string dirName(const std::string& p);
// The folder part as in dirName(), but "" when `p` has no separator.
std::string dirPart(const std::string& p);
// dir + separator + name. No separator added when dir is empty or already
// ends with one. On Windows the separator is the last one that dir uses ('\'
// if none).
std::string joinPath(const std::string& dir, const std::string& name);
// True for "/x" on all systems; on Windows also "C:\x", "C:/x", "\\srv\x".
bool isAbsolute(const std::string& p);
// The length of the root ("/" = 1, "C:\" = 3, "\\srv\share\" = up to the
// share), 0 for a relative path.
size_t rootLength(const std::string& p);
// True when `p` is only a root ("/", "C:\", "C:/").
bool isRoot(const std::string& p);
// Removes separators at the end, but keeps a root.
std::string trimSeps(std::string p);
// `p` made absolute against the current folder (no link resolution).
std::string absolutePath(const std::string& p);
// The part of `path` below the folder `dir` ("a/b.cf32" for "/d/a/b.cf32"
// and "/d"), or empty when `path` is not in `dir` or below it. Text only: no
// links are resolved. On Windows '/' and '\' are the same, and letters are
// compared without case (C:\Data and c:/data are the same folder).
std::string pathBelow(const std::string& path, const std::string& dir);

// ---------------------------------------------------------------------------
// Folders
// ---------------------------------------------------------------------------
std::string currentDir();     // empty if it cannot be read
std::string homeDir();        // $HOME; Windows: then %USERPROFILE%. Empty if unknown
std::string tempDir();        // $TMPDIR, then /tmp; Windows: GetTempPathW. No separator at the end
std::string userConfigDir();  // ~/.config/wvt; Windows: %APPDATA%\wvt
std::string executablePath(); // the running program, links resolved; empty if unknown
// The absolute path with links, "." and ".." resolved, or `p` unchanged
// if it does not exist.
std::string canonicalPath(const std::string& p);

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------
struct FileInfo {
    bool exists = false;
    bool dir = false;
    bool regular = false;
    int64_t size = 0;  // 64-bit on all systems (MSVC's struct stat is not)
};
// Follows links. exists == false (errno set) when the path cannot be read.
FileInfo stat(const std::string& p);
bool exists(const std::string& p);
// A file that the user can run (Windows: a file that exists).
bool isExecutable(const std::string& p);
// True when both paths name the same file (device and inode, or the Windows
// file ID). False if either does not exist.
bool sameFile(const std::string& a, const std::string& b);
// Free bytes for this user on the volume of `dir`, or -1 (errno set).
int64_t freeBytes(const std::string& dir);
// The names in `dir` (not "." and ".."), unsorted. False (errno set) if the
// folder cannot be read.
bool listDir(const std::string& dir, std::vector<std::string>& names);
// One folder. False (errno set) on error, also EEXIST when it exists.
bool makeDir(const std::string& p);

// A new file for writing in binary mode; fails with EEXIST if it exists
// (O_EXCL). The descriptor is not inherited by child programs. -1 on error
// (errno set).
int createNew(const std::string& p);
// createNew() as a FILE* in "wb" mode. nullptr on error (errno set).
FILE* openNewFile(const std::string& p);
// Writes all n bytes (retries EINTR and short writes). False (errno set) on
// error.
bool writeAll(int fd, const void* data, size_t n);
// Writes all n bytes at byte `offset`, then leaves the file position where
// it was (pwrite; Windows: seek, write, seek back). False (errno set) on error.
bool writeAt(int fd, uint64_t offset, const void* data, size_t n);
// close(). 0 or -1 (errno set).
int closeFd(int fd);
// fopen() with a UTF-8 path. Use "b" in the mode for binary data.
FILE* openFile(const std::string& p, const char* mode);
// unlink(). False (errno set) on error.
bool removeFile(const std::string& p);
// rmdir(): an empty folder. False (errno set) on error.
bool removeDir(const std::string& p);
// rm -rf: the folder and all in it. False on error.
bool removeTree(const std::string& p);
// A new folder in tempDir() with a unique name that starts with `prefix`
// (mkdtemp). Empty (errno set) on error.
std::string makeTempDir(const std::string& prefix);
// Moves `from` over `to` in one step, also when `to` exists (POSIX rename;
// Windows MoveFileExW with MOVEFILE_REPLACE_EXISTING). False (errno set).
bool replaceFile(const std::string& from, const std::string& to);

// ---------------------------------------------------------------------------
// Time, process and terminal
// ---------------------------------------------------------------------------
bool localTime(time_t t, struct tm& out);  // localtime_r
bool utcTime(time_t t, struct tm& out);    // gmtime_r
time_t timeFromUtc(struct tm& tm);         // timegm
int processId();
size_t pageSize();
// "Linux 6.8.0 x86_64", "Darwin 25.6.0 arm64", "Windows 10.0.26100 x86_64".
std::string systemDescription();
bool stdinIsTerminal();
bool stdoutIsTerminal();
// The scale of the main display: 1.5 for 144 dpi on Windows. 1 on Linux and
// macOS (wvt has the --scale option there).
float displayScale();

// setenv() and unsetenv(), for the self-checks. wvt itself does not change
// its environment (envVar() in log.h is not safe with a concurrent change).
void setEnv(const std::string& name, const std::string& value);
void unsetEnv(const std::string& name);

// Sets `flag` to 1 on Ctrl+C, and with `terminateToo` also on SIGTERM.
// Windows has no SIGTERM: there the flag is also set when the user closes
// the console window, logs off or shuts down. Windows stops the program a
// few seconds after such an event, so the handler waits up to 4 s, for the
// main thread to write the metadata and return.
void catchInterrupt(volatile std::sig_atomic_t& flag, bool terminateToo);

// Windows: UTF-8 output, and the escape codes of the progress lines in the
// console. Nothing on Linux and macOS.
void initConsole();
// Windows: when Explorer started wvt, the console window belongs to wvt
// only. Then this closes it (before the main window opens). A console that
// a shell owns stays. Nothing on Linux and macOS.
void releaseOwnConsole();

#ifdef _WIN32
// UTF-8 <-> UTF-16 for the Win32 calls.
std::wstring widen(const std::string& s);
std::string narrow(const std::wstring& s);
std::string narrow(const wchar_t* s);
// Sets errno from a Win32 error code (GetLastError()).
void setErrnoFromWin32(unsigned long code);
#endif

}  // namespace os
