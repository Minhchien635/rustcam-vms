#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod win32_ui;
#[cfg(target_os = "linux")]
mod linux_ui;

use std::fs::OpenOptions;
use std::io::Write;

fn main() {
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::env::set_current_dir(dir);
        }
    }

    std::panic::set_hook(Box::new(|info| {
        #[cfg(windows)]
        let log_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("camera_app_crash.log")))
            .unwrap_or_else(|| std::path::PathBuf::from("camera_app_crash.log"));
        #[cfg(not(windows))]
        let log_path = std::env::var_os("HOME")
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join(".local/share/rustcam-vms/camera_app_crash.log")
            })
            .unwrap_or_else(|| std::path::PathBuf::from("camera_app_crash.log"));
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
            let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "[{ts}] PANIC: {info}");
        }
    }));

    #[cfg(windows)]
    if let Err(e) = win32_ui::run() {
        eprintln!("RustCam VMS error: {e}");
    }
    #[cfg(target_os = "linux")]
    if let Err(e) = linux_ui::run() {
        eprintln!("RustCam VMS error: {e}");
    }
}
