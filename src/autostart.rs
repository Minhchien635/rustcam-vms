use std::ffi::OsStr;
use std::path::Path;

pub const AUTOSTART_ARG: &str = "--autostart";
pub const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const RUN_VALUE_NAME: &str = "RustCamVMS";

#[cfg(windows)]
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
#[cfg(windows)]
const KEY_QUERY_VALUE: u32 = 0x0001;
#[cfg(windows)]
const KEY_SET_VALUE: u32 = 0x0002;
#[cfg(windows)]
const REG_SZ: u32 = 1;
#[cfg(windows)]
const REG_EXPAND_SZ: u32 = 2;
#[cfg(windows)]
const ERROR_SUCCESS: i32 = 0;
#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: i32 = 2;

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn RegCreateKeyExW(
        hkey: isize,
        lp_sub_key: *const u16,
        reserved: u32,
        lp_class: *const u16,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *const std::ffi::c_void,
        phk_result: *mut isize,
        lpdw_disposition: *mut u32,
    ) -> i32;

    fn RegOpenKeyExW(
        hkey: isize,
        lp_sub_key: *const u16,
        ul_options: u32,
        sam_desired: u32,
        phk_result: *mut isize,
    ) -> i32;

    fn RegSetValueExW(
        hkey: isize,
        lp_value_name: *const u16,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;

    fn RegQueryValueExW(
        hkey: isize,
        lp_value_name: *const u16,
        lp_reserved: *const u32,
        lp_type: *mut u32,
        lp_data: *mut u8,
        lpcb_data: *mut u32,
    ) -> i32;

    fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> i32;

    fn RegCloseKey(hkey: isize) -> i32;

    #[cfg(test)]
    fn RegDeleteKeyW(hkey: isize, lp_sub_key: *const u16) -> i32;
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn has_autostart_arg<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    args.into_iter().any(|arg| {
        arg.as_ref()
            .to_str()
            .map(|s| s.eq_ignore_ascii_case(AUTOSTART_ARG))
            .unwrap_or(false)
    })
}

pub fn is_launched_via_autostart() -> bool {
    has_autostart_arg(std::env::args_os().skip(1))
}

pub fn format_run_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let clean = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    format!("\"{clean}\" {AUTOSTART_ARG}")
}

#[cfg(windows)]
pub fn query_run_value_in_subkey(subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = to_wide_null(subkey);
    let value_w = to_wide_null(value_name);
    let mut hkey: isize = 0;

    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return None;
        }

        let mut val_type: u32 = 0;
        let mut byte_len: u32 = 0;
        let rc_size = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut val_type,
            std::ptr::null_mut(),
            &mut byte_len,
        );
        if rc_size != ERROR_SUCCESS || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) || byte_len == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }

        let mut buf = vec![0u8; byte_len as usize];
        let rc_read = RegQueryValueExW(
            hkey,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut val_type,
            buf.as_mut_ptr(),
            &mut byte_len,
        );
        let _ = RegCloseKey(hkey);
        if rc_read != ERROR_SUCCESS || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
            return None;
        }

        let u16_count = (byte_len as usize) / 2;
        let mut wide = Vec::with_capacity(u16_count);
        for chunk in buf[..u16_count * 2].chunks_exact(2) {
            wide.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        while wide.last() == Some(&0) {
            wide.pop();
        }
        let val = String::from_utf16_lossy(&wide);
        if val.trim().is_empty() {
            None
        } else {
            Some(val)
        }
    }
}

#[cfg(not(windows))]
pub fn query_run_value_in_subkey(_subkey: &str, _value_name: &str) -> Option<String> {
    None
}

#[cfg(windows)]
pub fn set_run_value_in_subkey(
    subkey: &str,
    value_name: &str,
    command: Option<&str>,
) -> Result<(), String> {
    let subkey_w = to_wide_null(subkey);
    let value_w = to_wide_null(value_name);
    let mut hkey: isize = 0;

    unsafe {
        match command {
            Some(cmd) => {
                let mut disp: u32 = 0;
                let rc_open = RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    KEY_SET_VALUE,
                    std::ptr::null(),
                    &mut hkey,
                    &mut disp,
                );
                if rc_open != ERROR_SUCCESS {
                    return Err(format!(
                        "Không thể ghi cấu hình khởi động cùng Windows (mã lỗi Win32: {rc_open})."
                    ));
                }

                let data_w = to_wide_null(cmd);
                let byte_len = (data_w.len() * 2) as u32;
                let rc_set = RegSetValueExW(
                    hkey,
                    value_w.as_ptr(),
                    0,
                    REG_SZ,
                    data_w.as_ptr() as *const u8,
                    byte_len,
                );
                let _ = RegCloseKey(hkey);
                if rc_set != ERROR_SUCCESS {
                    return Err(format!(
                        "Không thể ghi cấu hình khởi động cùng Windows (mã lỗi Win32: {rc_set})."
                    ));
                }
                Ok(())
            }
            None => {
                let rc_open = RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey,
                );
                if rc_open == ERROR_FILE_NOT_FOUND {
                    return Ok(());
                }
                if rc_open != ERROR_SUCCESS {
                    return Err(format!(
                        "Không thể mở cấu hình khởi động cùng Windows (mã lỗi Win32: {rc_open})."
                    ));
                }

                let rc_del = RegDeleteValueW(hkey, value_w.as_ptr());
                let _ = RegCloseKey(hkey);
                if rc_del == ERROR_SUCCESS || rc_del == ERROR_FILE_NOT_FOUND {
                    Ok(())
                } else {
                    Err(format!(
                        "Không thể gỡ cấu hình khởi động cùng Windows (mã lỗi Win32: {rc_del})."
                    ))
                }
            }
        }
    }
}

#[cfg(not(windows))]
pub fn set_run_value_in_subkey(
    _subkey: &str,
    _value_name: &str,
    _command: Option<&str>,
) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_autostart_desktop_path() -> Option<std::path::PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let p = std::path::PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return Some(p.join("autostart").join("rustcam-vms.desktop"));
        }
    }
    std::env::var_os("HOME").map(|h| {
        std::path::PathBuf::from(h)
            .join(".config")
            .join("autostart")
            .join("rustcam-vms.desktop")
    })
}

#[cfg(target_os = "linux")]
pub fn is_autostart_registered() -> bool {
    linux_autostart_desktop_path()
        .map(|p| p.exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    let Some(desktop_path) = linux_autostart_desktop_path() else {
        return Err("Không xác định được thư mục ~/.config/autostart.".to_string());
    };
    if enabled {
        if let Some(parent) = desktop_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Không tạo được thư mục autostart: {e}"))?;
        }
        let exe = std::env::current_exe()
            .map_err(|e| format!("Không xác định được đường dẫn chương trình: {e}"))?;
        let exe_str = exe.to_string_lossy();
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=RustCam VMS\nComment=Xem & Quan Li Camera\nExec=\"{exe_str}\" {AUTOSTART_ARG}\nIcon=rustcam-vms\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
        std::fs::write(&desktop_path, content)
            .map_err(|e| format!("Không ghi được file autostart .desktop: {e}"))
    } else if desktop_path.exists() {
        std::fs::remove_file(&desktop_path)
            .map_err(|e| format!("Không xóa được file autostart .desktop: {e}"))
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
pub fn is_autostart_registered() -> bool {
    query_run_value_in_subkey(RUN_SUBKEY, RUN_VALUE_NAME).is_some()
}

#[cfg(not(target_os = "linux"))]
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("Không xác định được đường dẫn file exe: {e}"))?;
        let cmd = format_run_command(&exe);
        set_run_value_in_subkey(RUN_SUBKEY, RUN_VALUE_NAME, Some(&cmd))
    } else {
        set_run_value_in_subkey(RUN_SUBKEY, RUN_VALUE_NAME, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_run_command_quotes_and_strips_verbatim_prefix() {
        let p1 = Path::new(r"\\?\C:\Camera\camera-app.exe");
        assert_eq!(
            format_run_command(p1),
            "\"C:\\Camera\\camera-app.exe\" --autostart"
        );
        let p2 = Path::new(r"C:\Program Files\RustCam VMS\camera-app.exe");
        assert_eq!(
            format_run_command(p2),
            "\"C:\\Program Files\\RustCam VMS\\camera-app.exe\" --autostart"
        );
    }

    #[test]
    fn test_has_autostart_arg_detection() {
        assert!(has_autostart_arg(["--autostart"]));
        assert!(has_autostart_arg(["--foo", "--AUTOSTART", "bar"]));
        assert!(!has_autostart_arg(["--auto", "autostart"]));
        assert!(!has_autostart_arg(std::iter::empty::<&str>()));
    }

    #[cfg(windows)]
    #[test]
    fn test_hkcu_registry_roundtrip_isolated_subkey() {
        let test_subkey = "Software\\RustCamVMS_AutostartUnitTest";
        let test_val = "RustCamTestValue";

        // Ensure clean state before test
        let _ = set_run_value_in_subkey(test_subkey, test_val, None);

        let cmd1 = "\"C:\\Camera\\camera-app.exe\" --autostart";
        set_run_value_in_subkey(test_subkey, test_val, Some(cmd1)).expect("write cmd1");
        assert_eq!(
            query_run_value_in_subkey(test_subkey, test_val).as_deref(),
            Some(cmd1)
        );

        let cmd2 = "\"D:\\Moved Folder\\camera-app.exe\" --autostart";
        set_run_value_in_subkey(test_subkey, test_val, Some(cmd2)).expect("overwrite cmd2");
        assert_eq!(
            query_run_value_in_subkey(test_subkey, test_val).as_deref(),
            Some(cmd2)
        );

        set_run_value_in_subkey(test_subkey, test_val, None).expect("delete value");
        assert_eq!(query_run_value_in_subkey(test_subkey, test_val), None);

        // Deleting already-missing value succeeds
        set_run_value_in_subkey(test_subkey, test_val, None).expect("delete missing value");

        unsafe {
            let subkey_w = to_wide_null(test_subkey);
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr());
        }
    }
}
