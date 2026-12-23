#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod win32_ui;

use std::fs::OpenOptions;
use std::io::Write;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let log_path = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("camera_app_crash.log")))
            .unwrap_or_else(|| std::path::PathBuf::from("camera_app_crash.log"));
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
            let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "[{ts}] PANIC: {info}");
        }
    }));

    if let Err(e) = win32_ui::run() {
        eprintln!("RustCam VMS error: {e}");
    }
}
