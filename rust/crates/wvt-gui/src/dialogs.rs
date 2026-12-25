//! The file dialogs of the desktop. They block the window until they close. The start is a file
//! or a folder; one that is missing gives the nearest folder that exists.
use bstr::BString;
use rfd::FileDialog;
use wvt_common::os;

fn dialog(start: &[u8]) -> FileDialog {
    let start = os::expand_home(start);
    let mut folder = os::to_path(&start).into_owned();
    while !folder.is_dir() && folder.pop() {}
    let d = FileDialog::new();
    if folder.as_os_str().is_empty() {
        d
    } else {
        d.set_directory(folder)
    }
}
pub fn open_file(start: &[u8]) -> Option<BString> {
    dialog(start).pick_file().map(|p| os::from_path(&p))
}
pub fn open_files(start: &[u8]) -> Vec<BString> {
    dialog(start).pick_files().unwrap_or_default().iter().map(|p| os::from_path(p)).collect()
}
pub fn save_file(start: &[u8]) -> Option<BString> {
    let name = String::from_utf8_lossy(os::base_name(start)).into_owned();
    dialog(start).set_file_name(name).save_file().map(|p| os::from_path(&p))
}
pub fn pick_folder(start: &[u8]) -> Option<BString> {
    dialog(start).pick_folder().map(|p| os::from_path(&p))
}
