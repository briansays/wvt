//! Windows: a drive that goes away while a recording on it is open (issue #177). The tests raise the
//! exception that Windows then raises, so they need no drive. They are in a program of their own,
//! one after the other: another thread that gets memory could take the place of the view.
//! `cargo test -p wvt-io --test lost_drive -- --ignored` does it with a virtual disk.
#![cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Barrier;
use windows_sys::Win32::Foundation::EXCEPTION_IN_PAGE_ERROR;
use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;
use wvt_io::iq_file::IqFile;

const K: usize = 1024;

/// What Windows does in the thread that reads `at` when the drive is gone.
fn lose(f: &IqFile, at: usize) {
    let status_no_such_device = 0xC000_000E;
    let args = [0, f.data()[at..].as_ptr() as usize, status_no_such_device];
    // SAFETY: the handler of wvt-io takes it, and the program goes on here.
    unsafe { RaiseException(EXCEPTION_IN_PAGE_ERROR as u32, 0, 3, args.as_ptr()) };
}

/// The bytes where the file ends and the zeros start. Fails for any other content.
fn end_of_data(f: &IqFile) -> usize {
    let n = f.data().iter().position(|&b| b == 0).unwrap_or(f.data().len());
    assert!(f.data()[..n].iter().all(|&b| b == 7) && f.data()[n..].iter().all(|&b| b == 0));
    n
}

#[test]
fn a_lost_drive_gives_zeros() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.cf32");
    let size = 1000 * K + 123; // the end is not that of a page
    std::fs::write(&p, vec![7; size]).unwrap();
    let path = p.to_str().unwrap().as_bytes();
    let open = || IqFile::open(path).unwrap();

    let (f, other) = (open(), open());
    assert_eq!((end_of_data(&f), f.truncated()), (size, false));
    lose(&f, 700 * K + 5);
    assert!(f.truncated());
    assert_eq!(end_of_data(&f), 640 * K, "zeros from the 64 KiB block of the failure on");
    // Two threads can fail at the same time: the second one finds zero pages.
    lose(&f, 700 * K + 5);
    lose(&f, 999 * K);
    assert_eq!(end_of_data(&f), 640 * K);
    lose(&f, 200 * K);
    assert_eq!(end_of_data(&f), 192 * K);
    lose(&f, 0);
    assert_eq!(end_of_data(&f), 0);
    assert_eq!((end_of_data(&other), other.truncated()), (size, false), "each view has its own state");

    // Nothing keeps the file: Windows refuses to shorten one that is mapped.
    let shorten = || std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(10);
    assert!(shorten().is_err());
    drop((f, other));
    shorten().unwrap();

    // Again and again, so that a leak of the zero pages would show.
    std::fs::write(&p, vec![7; 64 * K * K]).unwrap();
    for _ in 0..4096 {
        let f = open();
        lose(&f, 63 * K * K);
        lose(&f, 100 * K);
        assert_eq!((f.data()[90 * K], f.data()[40 * K * K]), (0, 0));
        assert_eq!(f.data()[10], 7);
    }

    // Threads that read while the pages change see the file or zeros, and never stop.
    for _ in 0..50 {
        let (f, done) = (open(), AtomicBool::new(false));
        let started = Barrier::new(5); // a new thread gets memory for its stack
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    started.wait();
                    while !done.load(Relaxed) {
                        for at in (0..f.data().len()).step_by(4096) {
                            // SAFETY: inside the slice. Volatile: each round reads again.
                            let b = unsafe { std::ptr::read_volatile(&f.data()[at]) };
                            assert!(b == 7 || b == 0);
                        }
                    }
                });
            }
            started.wait();
            for at in (0..64).rev().step_by(4) {
                lose(&f, at * K * K);
            }
            done.store(true, Relaxed);
        });
        assert_eq!(end_of_data(&f), 3 * K * K);
    }
}

/// Runs commands of diskpart, which needs an administrator.
fn diskpart(folder: &std::path::Path, commands: &str) {
    let script = folder.join("diskpart.txt");
    std::fs::write(&script, commands).unwrap();
    let out = std::process::Command::new("diskpart").arg("/s").arg(&script).output().unwrap();
    assert!(out.status.success(), "{commands}\n{}", String::from_utf8_lossy(&out.stdout));
}

#[test]
#[ignore = "makes a virtual disk with the drive letter W:, as an administrator"]
fn a_real_disk_that_is_removed() {
    assert!(!std::path::Path::new("W:\\").exists(), "W: is in use");
    let d = tempfile::tempdir().unwrap();
    let select = format!("select vdisk file=\"{}\"\n", d.path().join("disk.vhd").display());
    let make = select.replace("select", "create").replace('\n', " maximum=300 type=expandable\n");
    let format = "create partition primary\nformat fs=ntfs quick label=wvt\nassign letter=W\n";
    diskpart(d.path(), &make);
    diskpart(d.path(), &format!("{select}attach vdisk\nrescan\n"));
    diskpart(d.path(), &format!("{select}{format}"));
    let size = 200 * K * K;
    std::fs::write("W:\\a.cf32", vec![7; size]).unwrap();
    // Off and on again, so that nothing of the file is in memory.
    diskpart(d.path(), &format!("{select}detach vdisk\n"));
    diskpart(d.path(), &format!("{select}attach vdisk\nrescan\n"));
    for _ in 0..100 {
        if std::path::Path::new("W:\\a.cf32").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let f = IqFile::open(b"W:\\a.cf32").unwrap();
    assert_eq!((f.data().len(), f.data()[0], f.truncated()), (size, 7, false));

    diskpart(d.path(), &format!("{select}detach vdisk\n"));
    assert!(!std::path::Path::new("W:\\").exists());
    // As the window does: several threads read parts of the file.
    let zeros: usize = std::thread::scope(|s| {
        let count = |t: usize| f.data()[t * 4096..].iter().step_by(4 * 4096).filter(|&&b| b == 0).count();
        let threads: Vec<_> = (0..4).map(|t| s.spawn(move || count(t))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    });
    println!("{zeros} of {} pages are zeros", size / 4096);
    assert!(zeros > 0 && f.truncated());
    end_of_data(&f);
}
