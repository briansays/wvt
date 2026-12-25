//! The console of Windows.
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Globalization::CP_UTF8;
use windows_sys::Win32::System::Console::{
    FreeConsole, GetConsoleMode, GetConsoleProcessList, GetConsoleWindow, GetStdHandle, SetConsoleMode,
    SetConsoleOutputCP, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};

/// UTF-8, and the codes that write a line again.
pub fn init() {
    // SAFETY: a wrong or missing handle only makes these functions fail.
    unsafe {
        SetConsoleOutputCP(CP_UTF8);
        for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let (handle, mut mode) = (GetStdHandle(id), 0);
            if handle != INVALID_HANDLE_VALUE && GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// Closes the console that Explorer or a shortcut opened for the window: no other program uses it.
pub fn release_own() {
    let mut ids = [0; 2];
    // SAFETY: the list has room for two.
    unsafe {
        if !GetConsoleWindow().is_null() && GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
            FreeConsole();
        }
    }
}
