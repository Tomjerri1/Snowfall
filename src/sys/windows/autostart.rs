//! "Start with Windows": the per-user Run entry the installer's autostart task also writes, so the installer and the
//! settings window always agree.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("Snowfall");

/// Whether Snowfall starts with Windows.
pub fn is_enabled() -> bool {
    // SAFETY: the key and value names are valid wide strings; no data is read back.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        ) == ERROR_SUCCESS
    }
}

/// Makes Snowfall start with Windows (this executable, quoted like the installer writes it) or stop doing so.
/// Returns whether the change was made.
pub fn set_enabled(on: bool) -> bool {
    if !on {
        // SAFETY: the key and value names are valid wide strings.
        let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE_NAME) };
        return result == ERROR_SUCCESS || !is_enabled();
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let command: Vec<u16> = format!("\"{}\"", exe.display())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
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
