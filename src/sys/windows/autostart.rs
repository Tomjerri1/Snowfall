//! Autostart: the per-user Run entry the installer's autostart task also writes, so the installer and the settings
//! window always agree.

use std::os::windows::ffi::OsStrExt;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Where Task Manager's Startup apps keeps an entry switched off without deleting it: a binary value whose first
/// byte is odd when the entry is disabled. With no value the entry is enabled.
const APPROVED_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const VALUE_NAME: PCWSTR = w!("Snowfall");

/// Whether Snowfall starts with Windows: its Run entry exists and Task Manager has not switched it off.
pub fn is_enabled() -> bool {
    // SAFETY: the key and value names are valid wide strings; no data is read back.
    let present = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        ) == ERROR_SUCCESS
    };
    present && !disabled_in_task_manager()
}

fn disabled_in_task_manager() -> bool {
    let mut data = [0u8; 64];
    let mut size = data.len() as u32;
    // SAFETY: `data` is writable for `size` bytes, and the call writes no more than that.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            APPROVED_KEY,
            VALUE_NAME,
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    result == ERROR_SUCCESS && size > 0 && data[0] & 1 == 1
}

/// Makes Snowfall start with Windows (this executable, quoted like the installer writes it) or stop doing so.
/// Returns whether the change was made.
pub fn set_enabled(on: bool) -> bool {
    // A state Task Manager kept would override the switch, so drop it: with no value the entry is enabled.
    // SAFETY: the key and value names are valid wide strings.
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE_NAME);
    }
    if !on {
        // SAFETY: the key and value names are valid wide strings.
        let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
        return result == ERROR_SUCCESS || !is_enabled();
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    // The path's own UTF-16 code units, so any file name survives unchanged.
    let mut command: Vec<u16> = vec![u16::from(b'"')];
    command.extend(exe.as_os_str().encode_wide());
    command.extend([u16::from(b'"'), 0]);
    // SAFETY: `command` is a NUL-terminated wide string that outlives the call; its size is passed in bytes.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            REG_SZ.0,
            Some(command.as_ptr().cast()),
            (command.len() * 2) as u32,
        ) == ERROR_SUCCESS
    }
}
