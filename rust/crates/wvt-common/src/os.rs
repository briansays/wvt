//! The operating system layer: path text with wvt's rules, and the file
//! operations that `std::fs` does not have in one call.
//!
//! Paths are byte strings in UTF-8, as in the C++ code. On Linux and macOS a
//! path that is not UTF-8 keeps its bytes.
use bstr::{BString, ByteSlice};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(windows)]
pub const SEP: u8 = b'\\';
#[cfg(not(windows))]
pub const SEP: u8 = b'/';

pub fn is_sep(c: u8) -> bool {
    c == b'/' || (cfg!(windows) && c == b'\\')
}

fn has_drive(p: &[u8]) -> bool {
    cfg!(windows) && p.len() >= 2 && p[1] == b':' && p[0].is_ascii_alphabetic()
}

/// The position of the last separator.
pub fn last_sep(p: &[u8]) -> Option<usize> {
    p.iter().rposition(|&c| is_sep(c))
}

/// The part after the last separator ("a/b.txt" -> "b.txt").
pub fn base_name(p: &[u8]) -> &[u8] {
    match last_sep(p) {
        Some(s) => &p[s + 1..],
        None if has_drive(p) => &p[2..], // "C:name"
        None => p,
    }
}

/// The length of the root ("/" = 1, "C:\" = 3, "\\srv\share\" = up to the share), 0 for a relative path.
pub fn root_length(p: &[u8]) -> usize {
    if cfg!(windows) && p.len() >= 2 && is_sep(p[0]) && is_sep(p[1]) {
        let next = |from: usize| p[from..].iter().position(|&c| is_sep(c)).map(|k| from + k);
        return next(2).and_then(|a| next(a + 1)).map_or(p.len(), |b| b + 1);
    }
    if has_drive(p) {
        return if p.len() >= 3 && is_sep(p[2]) { 3 } else { 2 };
    }
    usize::from(p.first().is_some_and(|&c| is_sep(c)))
}

pub fn is_absolute(p: &[u8]) -> bool {
    let r = root_length(p);
    r > 0 && !(r == 2 && p[1] == b':') // "C:x" is relative to the folder of drive C
}

/// True when `p` is only a root ("/", "C:\").
pub fn is_root(p: &[u8]) -> bool {
    !p.is_empty() && root_length(p) == p.len()
}

/// Without the separators at the end, but a root stays.
pub fn trim_seps(mut p: &[u8]) -> &[u8] {
    let keep = root_length(p).max(1);
    while p.len() > keep && is_sep(p[p.len() - 1]) {
        p = &p[..p.len() - 1];
    }
    p
}

/// The folder part, or "" when `p` has no separator.
pub fn dir_part(p: &[u8]) -> &[u8] {
    let r = root_length(p);
    match last_sep(p) {
        None => &p[..if r == 2 { 2 } else { 0 }],
        Some(s) if s < r => &p[..r], // the separator is part of the root: "/a" -> "/"
        Some(s) => &p[..s],
    }
}

/// The folder part: "a/b" -> "a", "/a" -> "/", "b" -> ".".
pub fn dir_name(p: &[u8]) -> &[u8] {
    match dir_part(p) {
        b"" => b".",
        d => d,
    }
}

/// dir + separator + name. No separator is added when dir is empty or ends with one.
pub fn join(dir: impl AsRef<[u8]>, name: impl AsRef<[u8]>) -> BString {
    let (dir, name) = (dir.as_ref(), name.as_ref());
    let mut out = dir.to_vec();
    if dir.last().is_some_and(|&c| !is_sep(c)) && !(dir.len() == 2 && has_drive(dir)) {
        out.push(last_sep(dir).map_or(SEP, |s| dir[s])); // the separator that the folder uses last
    }
    out.extend_from_slice(name);
    out.into()
}

/// `p` made absolute against the current folder (no link resolution).
pub fn absolute(p: &[u8]) -> BString {
    if p.is_empty() || is_absolute(p) {
        return p.into();
    }
    if has_drive(p) {
        // "C:x": the current folder of that drive
        return std::path::absolute(to_path(p)).map_or_else(|_| p.into(), |a| from_path(&a));
    }
    match std::env::current_dir() {
        Ok(cwd) => join(from_path(&cwd), p),
        Err(_) => p.into(),
    }
}

/// The part of `path` below the folder `dir` ("a/b" for "/d/a/b" and "/d"), or
/// `None` when it is not below it. Text only: no links are resolved.
pub fn path_below<'a>(path: &'a [u8], dir: &[u8]) -> Option<&'a [u8]> {
    let d = trim_seps(dir);
    let n = d.len();
    let root = is_sep(*d.last()?);
    if path.len() <= n || !(root || is_sep(path[n])) {
        return None;
    }
    let same =
        |(&a, &b): (&u8, &u8)| a == b || (cfg!(windows) && (is_sep(a) && is_sep(b) || a.eq_ignore_ascii_case(&b)));
    if !path.iter().zip(d).all(same) {
        return None;
    }
    let rest = path[n..].iter().position(|&c| !is_sep(c))?;
    Some(&path[n + rest..])
}

/// "~/x" -> "$HOME/x"
pub fn expand_home(p: &[u8]) -> BString {
    if p == b"~" || (p.len() >= 2 && p[0] == b'~' && is_sep(p[1])) {
        if let Some(mut home) = home_dir() {
            home.extend_from_slice(&p[1..]);
            return home;
        }
    }
    p.into()
}

/// The path for `std::fs`. On Windows, bytes that are not UTF-8 are replaced.
pub fn to_path(p: &[u8]) -> std::borrow::Cow<'_, Path> {
    p.to_path_lossy()
}

pub fn from_path(p: &Path) -> BString {
    <[u8]>::from_path(p).map_or_else(|| p.to_string_lossy().into_owned().into(), BString::from)
}

fn env(name: &str) -> Option<BString> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(|v| from_path(Path::new(&v)))
}

/// $HOME; Windows: then %USERPROFILE%.
pub fn home_dir() -> Option<BString> {
    env("HOME").or_else(|| if cfg!(windows) { env("USERPROFILE") } else { None })
}

/// $TMPDIR, then /tmp; Windows: the temporary folder of the user. No separator at the end.
pub fn temp_dir() -> BString {
    let d =
        if cfg!(windows) { from_path(&std::env::temp_dir()) } else { env("TMPDIR").unwrap_or_else(|| "/tmp".into()) };
    trim_seps(&d).into()
}

/// ~/.config/wvt; Windows: %APPDATA%\wvt
pub fn user_config_dir() -> BString {
    if cfg!(windows) {
        if let Some(a) = env("APPDATA") {
            return join(a, "wvt");
        }
        return home_dir().map_or("wvt".into(), |h| join(join(join(h, "AppData"), "Roaming"), "wvt"));
    }
    home_dir().map_or("~/.config/wvt".into(), |mut h| {
        h.extend_from_slice(b"/.config/wvt");
        h
    })
}

/// Whether two paths are the same file (also through links). False when one of
/// them does not exist.
pub fn same_file(a: &[u8], b: &[u8]) -> bool {
    #[cfg(unix)]
    let id = |p: &[u8]| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(to_path(p)).ok().map(|m| (m.dev(), m.ino()))
    };
    #[cfg(windows)]
    let id = win::file_id;
    id(a).is_some_and(|i| Some(i) == id(b))
}

/// The bytes that this user can still write in the folder `dir`.
pub fn free_bytes(dir: &[u8]) -> Option<u64> {
    #[cfg(unix)]
    {
        let dir = std::ffi::CString::new(dir).ok()?;
        let mut v = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: dir ends with a 0, and v has room for the result.
        if unsafe { libc::statvfs(dir.as_ptr(), v.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: statvfs filled it.
        let v = unsafe { v.assume_init() };
        #[allow(clippy::unnecessary_cast)] // the types differ between the systems
        Some(v.f_bavail as u64 * v.f_frsize as u64)
    }
    #[cfg(windows)]
    win::free_bytes(dir)
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use std::ptr::null_mut;

    /// BY_HANDLE_FILE_INFORMATION
    #[repr(C)]
    #[derive(Default)]
    struct FileInfo {
        attributes: u32,
        times: [u32; 6],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index: [u32; 2],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut FileInfo) -> i32;
        fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all_free: *mut u64) -> i32;
    }

    pub fn file_id(p: &[u8]) -> Option<(u32, [u32; 2])> {
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // folders too
        let f = std::fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(super::to_path(p))
            .ok()?;
        let mut i = FileInfo::default();
        // SAFETY: the handle is open, and i has the layout of the result.
        let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle().cast(), &mut i) } != 0;
        ok.then_some((i.volume, i.index))
    }
    pub fn free_bytes(dir: &[u8]) -> Option<u64> {
        let dir: Vec<u16> = super::to_path(dir).as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        // SAFETY: dir ends with a 0; the two results that are not needed can be null.
        let ok = unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, null_mut(), null_mut()) } != 0;
        ok.then_some(free)
    }
}

/// The folder of the running program, with links resolved.
pub fn executable_dir() -> Option<BString> {
    // Not std's own form: on Windows that starts with \\?\\, and ".." does not work after it.
    let exe = canonical(&from_path(&std::env::current_exe().ok()?));
    Some(dir_name(&exe).into())
}

/// The path with links, "." and ".." resolved, or `p` unchanged if it does not exist.
pub fn canonical(p: &[u8]) -> BString {
    match std::fs::canonicalize(to_path(p)) {
        Ok(c) => {
            let c = from_path(&c);
            match c.strip_prefix(br"\\?\") {
                Some(short) if has_drive(short) => short.into(), // easier to read
                _ => c,
            }
        }
        Err(_) => p.into(),
    }
}

/// The names of the regular files in `dir` that start with `prefix` and end
/// with `suffix`, sorted. Empty if the folder cannot be read.
pub fn list_files(dir: &[u8], prefix: &str, suffix: &str) -> Vec<BString> {
    let Ok(entries) = std::fs::read_dir(to_path(dir)) else { return Vec::new() };
    let mut out: Vec<BString> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .map(|e| from_path(Path::new(&e.file_name())))
        .filter(|n| {
            n.len() >= prefix.len() + suffix.len() && n.starts_with(prefix.as_bytes()) && n.ends_with(suffix.as_bytes())
        })
        .collect();
    out.sort();
    out
}

/// The text of a system error, without Rust's " (os error N)".
pub fn error_text(e: &io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error ") {
        Some(at) => s[..at].to_string(),
        None => s,
    }
}

/// mkdir -p
pub fn make_dirs(dir: &[u8]) -> Result<(), String> {
    let mut i = root_length(dir);
    while i <= dir.len() {
        let j = dir[i..].iter().position(|&c| is_sep(c)).map_or(dir.len(), |k| i + k);
        if j > i {
            let cur = &dir[..j];
            match std::fs::create_dir(to_path(cur)) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(format!("cannot create directory '{}': {}", cur.as_bstr(), error_text(&e)));
                }
                _ => {}
            }
        }
        i = j + 1;
    }
    Ok(())
}

/// A new file for writing; fails if it exists (`O_EXCL`), so a recording is never replaced.
pub fn create_new(p: &[u8]) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o644);
    o.open(to_path(p))
}

/// Writes all of `data` at byte `offset`. The file position stays where it was.
pub fn write_at(f: &File, offset: u64, data: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::write_all_at(f, data, offset)
    }
    #[cfg(windows)]
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = f;
        let pos = f.stream_position()?;
        f.seek(SeekFrom::Start(offset))?;
        let r = f.write_all(data);
        f.seek(SeekFrom::Start(pos))?;
        r
    }
}

/// Writes `text` to `<path>.tmp`, then moves it over `path`, so that `path` is
/// never half-written.
pub fn replace_file(path: &[u8], text: &[u8]) -> Result<(), String> {
    let mut tmp = path.to_vec();
    tmp.extend_from_slice(b".tmp");
    let cannot = |p: &[u8], e: &io::Error| format!("cannot write {}: {}", p.as_bstr(), error_text(e));
    let f = File::create(to_path(&tmp)).map_err(|e| cannot(&tmp, &e))?;
    let written = write_and_close(f, text);
    written.and_then(|()| std::fs::rename(to_path(&tmp), to_path(path))).map_err(|e| {
        let _ = std::fs::remove_file(to_path(&tmp));
        cannot(path, &e)
    })
}

fn write_and_close(mut f: File, text: &[u8]) -> io::Result<()> {
    io::Write::write_all(&mut f, text)?;
    close(f)
}

/// Closes the file and reports the error that `drop` ignores (a network drive
/// can refuse the last bytes only here).
pub fn close(f: File) -> io::Result<()> {
    #[cfg(unix)]
    {
        let fd = std::os::fd::IntoRawFd::into_raw_fd(f);
        // SAFETY: into_raw_fd gave this function the only owner of the descriptor.
        if unsafe { libc::close(fd) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(windows)]
    drop(f);
    Ok(())
}

/// "Linux 6.8.0 x86_64", "Darwin 25.6.0 arm64"
#[cfg(unix)]
pub fn system_description() -> String {
    // SAFETY: all zeros is a valid `utsname`, and uname() fills it with
    // NUL-terminated text when it returns 0.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return "unknown".into();
        }
        let text = |p: *const libc::c_char| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
        format!("{} {} {}", text(u.sysname.as_ptr()), text(u.release.as_ptr()), text(u.machine.as_ptr()))
    }
}

/// "Windows 10.0.22631 x86_64". Other functions than RtlGetVersion may give the version that the
/// manifest names.
#[cfg(windows)]
pub fn system_description() -> String {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::{
        GetNativeSystemInfo, OSVERSIONINFOW, PROCESSOR_ARCHITECTURE_AMD64, PROCESSOR_ARCHITECTURE_ARM64,
        PROCESSOR_ARCHITECTURE_INTEL, SYSTEM_INFO,
    };
    // SAFETY: all zeros is valid for both, and the functions only fill them. The union has the
    // processor in each of its forms.
    let (version, processor) = unsafe {
        let mut v = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..std::mem::zeroed() };
        let known = RtlGetVersion(&mut v) == 0;
        let mut s: SYSTEM_INFO = std::mem::zeroed();
        GetNativeSystemInfo(&mut s);
        (known.then_some(v), s.Anonymous.Anonymous.wProcessorArchitecture)
    };
    let mut text = String::from("Windows");
    if let Some(v) = version {
        text += &format!(" {}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber);
    }
    text += match processor {
        PROCESSOR_ARCHITECTURE_AMD64 => " x86_64",
        PROCESSOR_ARCHITECTURE_ARM64 => " arm64",
        PROCESSOR_ARCHITECTURE_INTEL => " x86",
        _ => "",
    };
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // The cases of os_check, "path text".
    #[test]
    fn path_text() {
        let s = |b: &[u8]| b.to_str().unwrap().to_string();
        assert_eq!(s(base_name(b"a/b.txt")), "b.txt");
        assert_eq!(s(base_name(b"b.txt")), "b.txt");
        assert_eq!(s(base_name(b"a/")), "");
        assert_eq!(s(dir_name(b"a/b")), "a");
        assert_eq!(s(dir_name(b"/a")), "/");
        assert_eq!(s(dir_name(b"b")), ".");
        assert_eq!(s(dir_part(b"b")), "");
        assert_eq!(s(dir_name(b"/")), "/");
        assert_eq!(join("a", "b"), format!("a{}b", SEP as char));
        assert_eq!(join("a/", "b"), "a/b");
        assert_eq!(join("", "b"), "b");
        assert_eq!(join("/x/y", "z"), "/x/y/z");
        assert!(is_absolute(b"/x") && !is_absolute(b"x/y") && !is_absolute(b""));
        assert!(is_root(b"/") && !is_root(b"/a"));
        assert_eq!(s(trim_seps(b"/a/b//")), "/a/b");
        assert_eq!(s(trim_seps(b"/")), "/");
        let below = |p: &str, d: &str| path_below(p.as_bytes(), d.as_bytes()).map(s);
        assert_eq!(below("/d/a/b.cf32", "/d").as_deref(), Some("a/b.cf32"));
        assert_eq!(below("/d/a/b.cf32", "/d/").as_deref(), Some("a/b.cf32"));
        assert_eq!(below("/dx/b.cf32", "/d"), None);
        assert_eq!(below("/d", "/d"), None);
        assert_eq!(below("/b.cf32", "/").as_deref(), Some("b.cf32"));
        assert_eq!(below("./b.cf32", ".").as_deref(), Some("b.cf32"));
        assert_eq!(absolute(b"/x"), "/x");
        assert_eq!(absolute(b"x"), join(from_path(&std::env::current_dir().unwrap()), "x"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_text() {
        assert_eq!(base_name(b"C:\\a\\b.txt"), b"b.txt");
        assert_eq!(base_name(b"C:b.txt"), b"b.txt");
        assert_eq!(dir_name(b"C:\\a\\b"), b"C:\\a");
        assert_eq!(dir_name(b"C:\\a"), b"C:\\");
        assert_eq!(dir_name(b"C:/a"), b"C:/");
        assert_eq!(dir_name(b"\\\\srv\\share\\x"), b"\\\\srv\\share\\");
        assert_eq!(join("C:\\a", "b"), "C:\\a\\b");
        assert_eq!(join("C:", "b"), "C:b");
        assert!(
            is_absolute(b"C:\\x") && is_absolute(b"C:/x") && is_absolute(b"\\\\srv\\share") && !is_absolute(b"C:x")
        );
        assert!(is_root(b"C:\\") && is_root(b"C:/") && !is_root(b"C:\\a"));
        assert_eq!(trim_seps(b"C:\\a\\"), b"C:\\a");
        assert_eq!(trim_seps(b"C:\\"), b"C:\\");
        assert_eq!(path_below(b"C:\\Data/a\\b.cf32", b"c:/data\\"), Some(&b"a\\b.cf32"[..]));
        assert_eq!(path_below(b"C:\\b.cf32", b"C:\\"), Some(&b"b.cf32"[..]));
    }

    #[test]
    fn files() {
        use std::io::Write;
        let t = tempfile::tempdir().unwrap();
        let dir = from_path(t.path());
        let w = join(&dir, "w.bin");
        let mut f = create_new(&w).unwrap();
        f.write_all(b"abcdef").unwrap();
        write_at(&f, 0, b"XY").unwrap();
        f.write_all(b"gh").unwrap();
        write_at(&f, 7, b"Z").unwrap();
        f.write_all(b"ij").unwrap();
        drop(f);
        assert_eq!(std::fs::read(to_path(&w)).unwrap(), b"XYcdefgZij");
        assert_eq!(create_new(&w).unwrap_err().kind(), io::ErrorKind::AlreadyExists);

        replace_file(&w, b"new").unwrap();
        assert_eq!(std::fs::read(to_path(&w)).unwrap(), b"new");
        assert_eq!(list_files(&dir, "w", ".bin"), ["w.bin"]);
        assert!(list_files(&dir, "w", ".tmp").is_empty(), "the temporary file is gone");

        make_dirs(&join(&dir, "a/b/c/")).unwrap();
        make_dirs(&join(&dir, "a/b")).unwrap();
        let e = make_dirs(&join(&w, "x")).unwrap_err();
        assert!(e.starts_with("cannot create directory '") && !e.contains("os error"), "{e}");
    }

    #[test]
    fn same_file_and_free_space() {
        let d = tempfile::tempdir().unwrap();
        let dir = from_path(d.path());
        let (a, b) = (join(&dir, "a.bin"), join(&dir, "b.bin"));
        std::fs::write(to_path(&a), b"x").unwrap();
        std::fs::write(to_path(&b), b"x").unwrap();
        assert!(same_file(&a, &a));
        assert!(same_file(&a, &join(join(&dir, "."), "a.bin")), "another path to it");
        assert!(!same_file(&a, &b), "the same bytes in another file");
        assert!(!same_file(&a, &join(&dir, "none")) && !same_file(&join(&dir, "none"), &join(&dir, "none")));
        assert!(free_bytes(&dir).is_some_and(|n| n > 0));
        assert_eq!(free_bytes(&join(&dir, "none")), None);
    }

    #[test]
    fn system() {
        assert!(!system_description().is_empty() && system_description() != "unknown");
        #[cfg(windows)]
        assert!(system_description().starts_with("Windows 10.0."), "{}", system_description());
        assert!(user_config_dir().ends_with_str("wvt"));
        assert!(to_path(&temp_dir()).is_dir());
        assert!(executable_dir().is_some());
    }
}
