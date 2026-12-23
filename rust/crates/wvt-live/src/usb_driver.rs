//! RTL-SDR sticks that are plugged in, but that librtlsdr cannot see because Windows has no
//! driver for them, or that of a television receiver.
#![cfg_attr(not(windows), allow(dead_code))]

/// Vendor and product of the sticks that librtlsdr 2.0.2 knows.
const STICKS: &[(u16, &[u16])] = &[
    (0x0bda, &[0x2832, 0x2838]),
    (0x0413, &[0x6680, 0x6f0f]),
    (0x0458, &[0x707f]),
    (0x0ccd, &[0x00a9, 0x00b3, 0x00b4, 0x00b5, 0x00b7, 0x00b8, 0x00b9, 0x00c0, 0x00c6, 0x00d3, 0x00d7, 0x00e0]),
    (0x1554, &[0x5020]),
    (0x15f4, &[0x0131, 0x0133]),
    (0x185b, &[0x0620, 0x0650, 0x0680]),
    (0x1b80, &[0xd393, 0xd394, 0xd395, 0xd397, 0xd398, 0xd39d, 0xd3a4, 0xd3a8, 0xd3af, 0xd3b0]),
    (0x1d19, &[0x1101, 0x1102, 0x1103, 0x1104]),
    (0x1f4d, &[0xa803, 0xb803, 0xc803, 0xd286, 0xd803]),
];

/// `id`: as Windows names a device, `USB\VID_0BDA&PID_2838&MI_00\...`. `service`: its driver,
/// "" without one.
fn lacks_driver(id: &str, service: &str) -> bool {
    let id = id.to_ascii_uppercase();
    let hex = |key: &str| u16::from_str_radix(id.split_once(key)?.1.get(..4)?, 16).ok();
    let (Some(vendor), Some(product)) = (hex("VID_"), hex("PID_")) else { return false };
    let known = STICKS.iter().any(|(v, products)| *v == vendor && products.contains(&product));
    // The samples come from interface 0; interface 1 is the remote control. usbccgp is the
    // driver of the whole stick when each interface has its own.
    let samples = !id.contains("&MI_") || id.contains("&MI_00");
    let good = ["winusb", "libusbk", "libusb0", "usbccgp"].iter().any(|s| service.eq_ignore_ascii_case(s));
    known && samples && !good
}

/// A stick is there, without a driver that librtlsdr can use.
#[cfg(windows)]
pub fn stick_lacks_driver() -> bool {
    devices().iter().any(|(id, service)| lacks_driver(id, service))
}

/// The USB devices that are plugged in, and their drivers.
#[cfg(windows)]
fn devices() -> Vec<(String, String)> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    let usb: Vec<u16> = "USB\0".encode_utf16().collect();
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut size = 0;
    // SAFETY: the filter ends with a NUL.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, usb.as_ptr(), flags) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut list = vec![0u16; size as usize];
    // SAFETY: the list has `size` characters. A list that grew since then is an error.
    if unsafe { CM_Get_Device_ID_ListW(usb.as_ptr(), list.as_mut_ptr(), size, flags) } != CR_SUCCESS {
        return Vec::new();
    }
    let service = |id: &[u16]| {
        let id: Vec<u16> = id.iter().copied().chain([0]).collect();
        let (mut device, mut text) = (0, [0u16; 256]);
        let mut bytes = size_of_val(&text) as u32;
        // SAFETY: `id` ends with a NUL, and `bytes` is the size of `text`.
        let found = unsafe {
            CM_Locate_DevNodeW(&mut device, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
                && CM_Get_DevNode_Registry_PropertyW(
                    device,
                    CM_DRP_SERVICE,
                    null_mut(),
                    text.as_mut_ptr().cast(),
                    &mut bytes,
                    0,
                ) == CR_SUCCESS
        };
        let end = if found { text.iter().position(|c| *c == 0).unwrap_or(0) } else { 0 };
        String::from_utf16_lossy(&text[..end])
    };
    let ids = list.split(|c| *c == 0).filter(|id| !id.is_empty());
    ids.map(|id| (String::from_utf16_lossy(id), service(id))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticks_without_a_driver() {
        assert!(lacks_driver(r"USB\VID_0BDA&PID_2838\00000001", ""));
        assert!(lacks_driver(r"usb\vid_0bda&pid_2838\1", ""));
        assert!(!lacks_driver(r"USB\VID_0BDA&PID_2838\00000001", "WinUSB"));
        // Each interface has a driver: that of the television receiver, or the good one.
        assert!(!lacks_driver(r"USB\VID_0BDA&PID_2838\00000001", "usbccgp"));
        assert!(lacks_driver(r"USB\VID_0BDA&PID_2838&MI_00\6&1&0&0000", "RTL2832UUSB"));
        assert!(!lacks_driver(r"USB\VID_0BDA&PID_2838&MI_00\6&1&0&0000", "WINUSB"));
        assert!(!lacks_driver(r"USB\VID_0BDA&PID_2838&MI_01\6&1&0&0001", ""));
        // Other devices: a hub, another device of Realtek, a name without numbers.
        assert!(!lacks_driver(r"USB\VID_0E0F&PID_0002\6&1&0&7", ""));
        assert!(!lacks_driver(r"USB\VID_0BDA&PID_8153\1", ""));
        assert!(!lacks_driver(r"USB\ROOT_HUB30\4&1", "") && !lacks_driver("USB\\VID_0B", ""));
    }

    #[cfg(windows)]
    #[test]
    fn devices_of_this_computer() {
        // There may be none; those that are there have a name.
        assert!(devices().iter().all(|(id, _)| id.to_ascii_uppercase().starts_with("USB\\")));
    }
}
