//! Windows startup registry integration (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

use anyhow::{Context, Result};
use windows::Win32::System::Registry::*;
use windows::core::{HSTRING, PCWSTR};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Crips";

pub fn set_autostart(enabled: bool) -> Result<()> {
    let subkey = HSTRING::from(RUN_SUBKEY);
    let val_name = HSTRING::from(VALUE_NAME);
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), Some(0), KEY_SET_VALUE, &mut hkey)
            .ok()
            .context("RegOpenKeyExW")?;

        let res = if enabled {
            let exe = std::env::current_exe().context("current_exe")?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), Some(0), REG_SZ, Some(bytes))
                .ok()
                .context("RegSetValueExW")
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}
