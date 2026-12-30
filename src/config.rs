use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_FILE_NAME: &str = "cameras_config.json";

pub const MAX_GRID_SLOTS: usize = 64;
pub const MAX_GRID_DIM: usize = 8;
pub const RECOMMENDED_MIN_TILE_W: i32 = 240;
pub const RECOMMENDED_MIN_TILE_H: i32 = 165;
pub const HARD_MIN_TILE_W: i32 = 180;
pub const HARD_MIN_TILE_H: i32 = 120;

/// Returns recommended `(rows, cols)` that keeps each tile >= 240x165 px.
pub fn recommend_grid_for_area(width: i32, height: i32) -> (usize, usize) {
    let cols = ((width.max(1) + 2) / (RECOMMENDED_MIN_TILE_W + 2))
        .clamp(1, MAX_GRID_DIM as i32) as usize;
    let rows = ((height.max(1) + 2) / (RECOMMENDED_MIN_TILE_H + 2))
        .clamp(1, MAX_GRID_DIM as i32) as usize;
    (rows, cols)
}

/// Returns maximum readable `(rows, cols)` that keeps each tile >= 180x120 px.
pub fn max_readable_grid_for_area(width: i32, height: i32) -> (usize, usize) {
    let cols = ((width.max(1) + 2) / (HARD_MIN_TILE_W + 2))
        .clamp(1, MAX_GRID_DIM as i32) as usize;
    let rows = ((height.max(1) + 2) / (HARD_MIN_TILE_H + 2))
        .clamp(1, MAX_GRID_DIM as i32) as usize;
    (rows, cols)
}

/// Computes `(tile_w, tile_h)` for a given canvas size and `(rows, cols)`.
pub fn tile_size_for_grid(width: i32, height: i32, rows: usize, cols: usize) -> (i32, i32) {
    let r = rows.clamp(1, MAX_GRID_DIM) as i32;
    let c = cols.clamp(1, MAX_GRID_DIM) as i32;
    let gap = if r * c > 16 { 2 } else { 4 };
    let tw = ((width - gap * (c - 1)) / c).max(1);
    let th = ((height - gap * (r - 1)) / r).max(1);
    (tw, th)
}

#[cfg(windows)]
#[repr(C)]
struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

#[cfg(windows)]
extern "system" {
    fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
}

#[derive(Debug, Clone)]
pub struct SystemResources {
    pub cpu_cores: usize,
    pub total_ram_mb: u64,
    pub avail_ram_mb: u64,
    pub memory_load_pct: u32,
    pub max_cameras: usize,
    pub tier_label_vi: &'static str,
}

impl SystemResources {
    pub fn probe() -> Self {
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);

        let (total_ram_mb, avail_ram_mb, memory_load_pct) = {
            #[cfg(windows)]
            unsafe {
                let mut mem = MemoryStatusEx {
                    dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
                    dw_memory_load: 0,
                    ull_total_phys: 0,
                    ull_avail_phys: 0,
                    ull_total_page_file: 0,
                    ull_avail_page_file: 0,
                    ull_total_virtual: 0,
                    ull_avail_virtual: 0,
                    ull_avail_extended_virtual: 0,
                };
                if GlobalMemoryStatusEx(&mut mem) != 0 {
                    (
                        mem.ull_total_phys / (1024 * 1024),
                        mem.ull_avail_phys / (1024 * 1024),
                        mem.dw_memory_load,
                    )
                } else {
                    (2048, 1024, 50)
                }
            }
            #[cfg(target_os = "linux")]
            {
                let mut total_kb: u64 = 0;
                let mut avail_kb: u64 = 0;
                if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
                    for line in meminfo.lines() {
                        if let Some(rest) = line.strip_prefix("MemTotal:") {
                            total_kb = rest
                                .split_whitespace()
                                .next()
                                .and_then(|v| v.parse::<u64>().ok())
                                .unwrap_or(0);
                        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                            avail_kb = rest
                                .split_whitespace()
                                .next()
                                .and_then(|v| v.parse::<u64>().ok())
                                .unwrap_or(0);
                        }
                    }
                }
                if total_kb > 0 {
                    let total_mb = total_kb / 1024;
                    let avail_mb = avail_kb / 1024;
                    let load_pct = (((total_kb.saturating_sub(avail_kb)) * 100) / total_kb) as u32;
                    (total_mb, avail_mb, load_pct.min(100))
                } else {
                    (2048, 1024, 50)
                }
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            {
                (2048, 1024, 50)
            }
        };

        let (max_cameras, tier_label_vi) =
            compute_hardware_camera_budget(cpu_cores, total_ram_mb, avail_ram_mb);
        Self {
            cpu_cores,
            total_ram_mb,
            avail_ram_mb,
            memory_load_pct,
            max_cameras,
            tier_label_vi,
        }
    }
}

/// Computes a safe maximum number of concurrent decoded cameras based on CPU cores,
/// total physical RAM, and currently available free RAM.
pub fn compute_hardware_camera_budget(
    cpu_cores: usize,
    total_ram_mb: u64,
    avail_ram_mb: u64,
) -> (usize, &'static str) {
    let cpu_cap = match cpu_cores {
        0..=1 => 4,
        2 => 6,
        3 => 9,
        4 => 16,
        5..=6 => 25,
        7..=8 => 36,
        9..=12 => 48,
        _ => MAX_GRID_SLOTS,
    };
    let total_ram_cap = if total_ram_mb < 1536 {
        4
    } else if total_ram_mb < 3072 {
        9
    } else if total_ram_mb < 5120 {
        16
    } else if total_ram_mb < 9216 {
        36
    } else {
        MAX_GRID_SLOTS
    };
    // Keep at least 350 MB free for Windows OS; reserve ~24 MB per decoded camera stream.
    let avail_cap = (avail_ram_mb.saturating_sub(350) / 24) as usize;
    let max_cameras = cpu_cap.min(total_ram_cap).min(avail_cap).clamp(1, MAX_GRID_SLOTS);
    let tier = match max_cameras {
        1..=6 => "Cấu hình thấp",
        7..=16 => "Cấu hình trung bình",
        17..=36 => "Cấu hình khá",
        _ => "Cấu hình mạnh",
    };
    (max_cameras, tier)
}

/// Picks the fullest balanced `(rows, cols)` grid that fits BOTH screen readability
/// and hardware camera budget (`max_cameras`).
pub fn recommend_grid_for_area_and_hw(
    width: i32,
    height: i32,
    max_cameras: usize,
) -> (usize, usize) {
    let (sr, sc) = recommend_grid_for_area(width, height);
    let cap = max_cameras.clamp(1, MAX_GRID_SLOTS);
    if sr * sc <= cap {
        return (sr, sc);
    }
    let mut best = (1usize, 1usize);
    let mut best_score = (1usize, 1i32, 0i32);
    for r in 1..=sr {
        for c in 1..=sc {
            let n = r * c;
            if n <= cap {
                let landscape_bonus = if c >= r { 1 } else { 0 };
                let balance = -((c as i32 - r as i32).abs());
                let score = (n, landscape_bonus, balance);
                if score > best_score {
                    best_score = score;
                    best = (r, c);
                }
            }
        }
    }
    best
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DeviceProtocol {
    #[default]
    Auto,
    TvtNvms9000,
    HikvisionIsapi,
    DahuaCgi,
    Onvif,
}

impl DeviceProtocol {
    pub fn label_vi(self) -> &'static str {
        match self {
            DeviceProtocol::Auto => "Tự động",
            DeviceProtocol::TvtNvms9000 => "TVT",
            DeviceProtocol::HikvisionIsapi => "Hikvision",
            DeviceProtocol::DahuaCgi => "Dahua/KBV",
            DeviceProtocol::Onvif => "ONVIF",
        }
    }
}

pub fn detect_protocol_hint(web_url: &str) -> DeviceProtocol {
    let lower = web_url.to_lowercase();
    if lower.contains("/doc/page/login") || lower.contains("/isapi") {
        DeviceProtocol::HikvisionIsapi
    } else if lower.contains("/pages/login.htm") {
        DeviceProtocol::TvtNvms9000
    } else if lower.contains("/cgi-bin/")
        || lower.contains("/web_caps/")
        || lower.contains("rpc2_login")
    {
        DeviceProtocol::DahuaCgi
    } else if lower.contains("/onvif/") {
        DeviceProtocol::Onvif
    } else {
        DeviceProtocol::Auto
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvrDeviceConfig {
    pub id: String,
    pub name: String,
    pub web_url: String,
    pub host: String,
    pub http_port: u16,
    pub rtsp_port_override: Option<u16>,
    pub username: String,
    pub password: String,
    pub enabled: bool,
    #[serde(default)]
    pub protocol: DeviceProtocol,
    #[serde(default = "default_true")]
    pub remember_password: bool,
    #[serde(default)]
    pub max_rtsp_streams: Option<u16>,
}

impl NvrDeviceConfig {
    pub fn effective_rtsp_port(&self, discovered_rtsp_port: Option<u16>) -> u16 {
        self.rtsp_port_override
            .or(discovered_rtsp_port)
            .unwrap_or(554)
    }

    fn resolved_or_hinted_protocol(&self, resolved_proto: Option<DeviceProtocol>) -> DeviceProtocol {
        let proto = resolved_proto
            .filter(|p| *p != DeviceProtocol::Auto)
            .unwrap_or(self.protocol);
        if proto == DeviceProtocol::Auto {
            detect_protocol_hint(&self.web_url)
        } else {
            proto
        }
    }

    /// Hard per-protocol safety ceiling so embedded DVRs cannot be overloaded
    /// even if `max_rtsp_streams` is edited manually in JSON.
    pub fn protocol_hard_max_streams(&self, resolved_proto: Option<DeviceProtocol>) -> usize {
        match self.resolved_or_hinted_protocol(resolved_proto) {
            DeviceProtocol::TvtNvms9000 => 8,
            DeviceProtocol::Onvif => 16,
            DeviceProtocol::HikvisionIsapi | DeviceProtocol::DahuaCgi => 24,
            DeviceProtocol::Auto => 16,
        }
    }

    pub fn effective_max_rtsp_streams(&self, resolved_proto: Option<DeviceProtocol>) -> usize {
        let hard_max = self.protocol_hard_max_streams(resolved_proto);
        if let Some(n) = self.max_rtsp_streams {
            if n > 0 {
                return (n as usize).clamp(1, hard_max);
            }
        }
        match self.resolved_or_hinted_protocol(resolved_proto) {
            DeviceProtocol::TvtNvms9000 => 6,
            DeviceProtocol::HikvisionIsapi | DeviceProtocol::DahuaCgi => 16,
            DeviceProtocol::Onvif | DeviceProtocol::Auto => 12,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCameraConfig {
    pub id: String,
    pub name: String,
    pub rtsp_main_url: String,
    pub rtsp_sub_url: String,
    pub username: String,
    pub password: String,
    pub group: String,
    pub notes: String,
    #[serde(default = "default_true")]
    pub remember_password: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItConfigGuide {
    pub mo_ta: &'static str,
    pub quy_tac_mat_khau: &'static str,
    pub cac_giao_thuc_protocol: [&'static str; 5],
    pub gioi_han_luong_max_rtsp_streams: &'static str,
    pub luu_phien_xem_view_session: &'static str,
    pub tu_khoi_dong_auto_start_on_boot: &'static str,
    pub mau_url_rtsp_pho_bien: [&'static str; 4],
    pub vi_du_devices: Vec<NvrDeviceConfig>,
    pub vi_du_custom_cameras: Vec<CustomCameraConfig>,
}

impl Default for ItConfigGuide {
    fn default() -> Self {
        Self {
            mo_ta: "Có thể sửa file cameras_config.json (UTF-8) khi đã tắt app, hoặc thêm/sửa trực tiếp trong tab 'Quản lí Camera'. Mục _huong_dan_it chỉ mang tính tham khảo cho IT mới — app tự động bỏ qua khi đọc.",
            quy_tac_mat_khau: "Khi remember_password=true, có thể nhập mật khẩu thường vào \"password\"; lần mở app tiếp theo sẽ tự mã hóa di động ChaCha20-HMAC-SHA256 (\"enc1:...\", copy được giữa các máy Windows 7–11). File cũ dùng \"dpapi:...\" sẽ tự nâng cấp sang \"enc1:...\" khi mở lại trên máy gốc. Nếu remember_password=false, mật khẩu sẽ bị xóa khỏi file và app sẽ hỏi khi khởi động.",
            cac_giao_thuc_protocol: [
                "Auto: tự động nhận diện giao thức theo thứ tự URL/cổng",
                "HikvisionIsapi: đầu ghi/camera Hikvision, HiLook, Epcom",
                "DahuaCgi: đầu ghi/camera Dahua, KBVision, Amcrest",
                "TvtNvms9000: đầu ghi TVT / SuperLive (NVMS-9000 XML)",
                "Onvif: chuẩn quốc tế ONVIF Profile S (xem trực tiếp) / Profile G (xem lại nếu hỗ trợ)",
            ],
            gioi_han_luong_max_rtsp_streams: "Đặt null để app tự bảo vệ theo chuẩn dùng chung (TVT=6, ONVIF=12, Hikvision/Dahua=16). Nếu IT điền số thủ công, app vẫn ép trần cứng an toàn (TVT<=8, ONVIF<=16, Hikvision/Dahua<=24).",
            luu_phien_xem_view_session: "App tự động lưu kích thước lưới, các kênh đang xem theo từng ô, chất lượng luồng, chế độ tiết kiệm CPU và trạng thái phóng to cửa sổ khi thoát. Khi mở lại, app khôi phục y hệt và chỉ tự thay bằng kênh online khác nếu đầu ghi tắt/lỗi hoặc kênh đã offline.",
            tu_khoi_dong_auto_start_on_boot: "Đặt auto_start_on_boot=true (hoặc tick 'Tự bật xem khi mở máy' trên giao diện) để app tự đăng ký khởi động cùng Windows (HKCU\\...\\Run) và tự động kết nối phát camera ngay khi mở máy.",
            mau_url_rtsp_pho_bien: [
                "Hikvision: rtsp://<ip>:554/Streaming/Channels/101 (chính) | 102 (phụ)",
                "Dahua/KBVision: rtsp://<ip>:554/cam/realmonitor?channel=1&subtype=0 (chính) | subtype=1 (phụ)",
                "TVT: rtsp://<ip>:554/?chID=1&streamType=main&linkType=tcp (chính) | streamType=sub (phụ)",
                "UNV/ONVIF: rtsp://<ip>:554/unicast/c1/s0/live (chính) | s1 (phụ)",
            ],
            vi_du_devices: vec![
                NvrDeviceConfig {
                    id: "vi-du-hikvision".to_string(),
                    name: "VD Đầu ghi Hikvision".to_string(),
                    web_url: "http://192.168.1.100/doc/page/login.asp".to_string(),
                    host: "192.168.1.100".to_string(),
                    http_port: 80,
                    rtsp_port_override: None,
                    username: "admin".to_string(),
                    password: "nhap_mat_khau_vao_day".to_string(),
                    enabled: true,
                    protocol: DeviceProtocol::HikvisionIsapi,
                    remember_password: true,
                    max_rtsp_streams: None,
                },
                NvrDeviceConfig {
                    id: "vi-du-dahua".to_string(),
                    name: "VD Đầu ghi Dahua / KBVision".to_string(),
                    web_url: "http://192.168.1.102".to_string(),
                    host: "192.168.1.102".to_string(),
                    http_port: 80,
                    rtsp_port_override: Some(554),
                    username: "admin".to_string(),
                    password: "nhap_mat_khau_vao_day".to_string(),
                    enabled: true,
                    protocol: DeviceProtocol::DahuaCgi,
                    remember_password: true,
                    max_rtsp_streams: Some(12),
                },
                NvrDeviceConfig {
                    id: "vi-du-tvt".to_string(),
                    name: "VD Đầu ghi TVT".to_string(),
                    web_url: "http://192.168.1.101:81/Pages/login.htm".to_string(),
                    host: "192.168.1.101".to_string(),
                    http_port: 81,
                    rtsp_port_override: None,
                    username: "admin".to_string(),
                    password: "nhap_mat_khau_vao_day".to_string(),
                    enabled: true,
                    protocol: DeviceProtocol::TvtNvms9000,
                    remember_password: true,
                    max_rtsp_streams: Some(6),
                },
                NvrDeviceConfig {
                    id: "vi-du-onvif".to_string(),
                    name: "VD Thiết bị ONVIF".to_string(),
                    web_url: "http://192.168.1.103:8080/onvif/device_service".to_string(),
                    host: "192.168.1.103".to_string(),
                    http_port: 8080,
                    rtsp_port_override: None,
                    username: "admin".to_string(),
                    password: "nhap_mat_khau_vao_day".to_string(),
                    enabled: true,
                    protocol: DeviceProtocol::Onvif,
                    remember_password: true,
                    max_rtsp_streams: None,
                },
            ],
            vi_du_custom_cameras: vec![CustomCameraConfig {
                id: "vi-du-rtsp-1".to_string(),
                name: "VD Camera IP cổng chính".to_string(),
                rtsp_main_url: "rtsp://192.168.1.150:554/Streaming/Channels/101".to_string(),
                rtsp_sub_url: "rtsp://192.168.1.150:554/Streaming/Channels/102".to_string(),
                username: "admin".to_string(),
                password: "nhap_mat_khau_vao_day".to_string(),
                group: "Khu vực cổng".to_string(),
                notes: "Thêm tay khi thiết bị không thuộc đầu ghi".to_string(),
                remember_password: true,
            }],
        }
    }
}

fn default_grid_dim() -> usize {
    2
}

fn default_stream_profile_str() -> String {
    "Auto".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ViewSessionConfig {
    #[serde(default = "default_grid_dim")]
    pub grid_rows: usize,
    #[serde(default = "default_grid_dim")]
    pub grid_cols: usize,
    #[serde(default)]
    pub selected_slot: usize,
    #[serde(default)]
    pub maximized_slot: Option<usize>,
    #[serde(default = "default_stream_profile_str")]
    pub stream_profile: String,
    #[serde(default)]
    pub low_cpu: bool,
    #[serde(default)]
    pub device_filter: Option<String>,
    #[serde(default)]
    pub window_maximized: bool,
    #[serde(default)]
    pub slot_camera_keys: Vec<Option<String>>,
}

/// Returns the owning device ID prefix of a camera key (`"dev_id:guid"` -> `"dev_id"`,
/// `"custom:cam_id"` -> `"custom"`).
pub fn camera_key_device_id(key: &str) -> &str {
    key.split(':').next().unwrap_or("")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(rename = "_huong_dan_it", skip_deserializing)]
    pub it_guide: ItConfigGuide,
    #[serde(default)]
    pub schema_version: u32,
    pub devices: Vec<NvrDeviceConfig>,
    pub custom_cameras: Vec<CustomCameraConfig>,
    #[serde(default = "default_snapshots_dir")]
    pub snapshots_dir: String,
    #[serde(default = "default_recordings_dir")]
    pub recordings_dir: String,
    #[serde(default)]
    pub view_session: Option<ViewSessionConfig>,
    #[serde(default)]
    pub auto_start_on_boot: bool,
}

fn default_snapshots_dir() -> String {
    "snapshots".to_string()
}

fn default_recordings_dir() -> String {
    "recordings".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            it_guide: ItConfigGuide::default(),
            schema_version: 5,
            devices: Vec::new(),
            custom_cameras: Vec::new(),
            snapshots_dir: default_snapshots_dir(),
            recordings_dir: default_recordings_dir(),
            view_session: None,
            auto_start_on_boot: false,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        #[cfg(target_os = "linux")]
        {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    let exe_cfg = dir.join(CONFIG_FILE_NAME);
                    if exe_cfg.exists() {
                        return exe_cfg;
                    }
                }
            }
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
                let p = PathBuf::from(xdg);
                if !p.as_os_str().is_empty() {
                    return p.join("rustcam-vms").join(CONFIG_FILE_NAME);
                }
            }
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home)
                    .join(".config")
                    .join("rustcam-vms")
                    .join(CONFIG_FILE_NAME);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let p = dir.join(CONFIG_FILE_NAME);
                if p.exists() {
                    return p;
                }
                let cwd_p = PathBuf::from(CONFIG_FILE_NAME);
                if cwd_p.exists() {
                    return cwd_p;
                }
                return p;
            }
        }
        PathBuf::from(CONFIG_FILE_NAME)
    }

    pub fn load() -> Self {
        Self::load_with_warning().0
    }

    pub fn load_with_warning() -> (Self, Option<String>) {
        let path = Self::config_path();
        Self::load_from_path_with_warning(&path)
    }

    pub fn load_from_path_with_warning(path: &Path) -> (Self, Option<String>) {
        let mut warning = None;
        if let Ok(data) = fs::read_to_string(path) {
            let cleaned = data.trim_start_matches('\u{feff}');
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(cleaned) {
                let mut needs_save = false;
                if cfg.schema_version < 5 {
                    cfg.schema_version = 5;
                    needs_save = true;
                }
                if cfg.decrypt_passwords_in_place() {
                    needs_save = true;
                }
                if needs_save {
                    let _ = cfg.save_to(path);
                }
                return (cfg, None);
            }
            if !cleaned.trim().is_empty() {
                let bak_name = format!(
                    "corrupt_{}.bak",
                    chrono::Local::now().format("%Y%m%d_%H%M%S")
                );
                let bak_path = path.with_extension(&bak_name);
                let _ = fs::copy(path, &bak_path);
                let display_name = bak_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or(bak_name);
                warning = Some(format!(
                    "File cấu hình bị lỗi cú pháp — đã sao lưu bản cũ sang '{display_name}' và khởi tạo cấu hình mặc định."
                ));
            }
        }
        let default_cfg = Self::default();
        let _ = default_cfg.save_to(path);
        (default_cfg, warning)
    }

    /// Decrypts `enc1:` / legacy `dpapi:` passwords into memory and returns `true` if the file
    /// should be re-saved (e.g. legacy plaintext, old machine-bound `dpapi:` upgrade to portable
    /// `enc1:`, or unremembered password was present).
    pub fn decrypt_passwords_in_place(&mut self) -> bool {
        let mut needs_resave = false;
        for d in &mut self.devices {
            if !d.remember_password {
                if !d.password.is_empty() {
                    d.password.clear();
                    needs_resave = true;
                }
            } else if !d.password.is_empty() {
                if crate::crypto::is_encrypted(&d.password) {
                    let was_dpapi = d.password.starts_with(crate::crypto::DPAPI_PREFIX);
                    match crate::crypto::decrypt_password(&d.password) {
                        Ok(plain) => {
                            d.password = plain;
                            if was_dpapi {
                                needs_resave = true;
                            }
                        }
                        Err(_) => d.password.clear(),
                    }
                } else {
                    needs_resave = true;
                }
            }
        }
        for c in &mut self.custom_cameras {
            if !c.remember_password {
                if !c.password.is_empty() {
                    c.password.clear();
                    needs_resave = true;
                }
            } else if !c.password.is_empty() {
                if crate::crypto::is_encrypted(&c.password) {
                    let was_dpapi = c.password.starts_with(crate::crypto::DPAPI_PREFIX);
                    match crate::crypto::decrypt_password(&c.password) {
                        Ok(plain) => {
                            c.password = plain;
                            if was_dpapi {
                                needs_resave = true;
                            }
                        }
                        Err(_) => c.password.clear(),
                    }
                } else {
                    needs_resave = true;
                }
            }
        }
        needs_resave
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let mut to_save = self.clone();
        to_save.it_guide = ItConfigGuide::default();
        for d in &mut to_save.devices {
            if d.remember_password && !d.password.is_empty() {
                d.password = crate::crypto::encrypt_password(&d.password)?;
            } else {
                d.password.clear();
            }
        }
        for c in &mut to_save.custom_cameras {
            if c.remember_password && !c.password.is_empty() {
                c.password = crate::crypto::encrypt_password(&c.password)?;
            } else {
                c.password.clear();
            }
        }
        let json = serde_json::to_string_pretty(&to_save)
            .map_err(|e| format!("Không thể serialize cấu hình: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, &json).is_ok() {
            if fs::rename(&tmp, path).is_ok() {
                return Ok(());
            }
            let _ = fs::remove_file(&tmp);
        }
        fs::write(path, &json).map_err(|e| format!("Không thể ghi file cấu hình: {e}"))
    }
}

/// Parses a camera web URL such as `http://192.168.1.101:81/Pages/login.htm`
/// or a bare host:port (`192.168.1.101:81`) or bare IP (`192.168.1.100`).
/// Returns `(host, http_port)`.
pub fn parse_web_url(input: &str) -> (String, u16) {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return (String::new(), 80);
    }

    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (80u16, r)
    } else {
        (80u16, trimmed)
    };

    // Strip path, query, fragment
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .trim();

    // Strip optional userinfo@
    let host_port = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .trim();

    // IPv6 literal [::1]:81
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        if let Some(end) = after_bracket.find(']') {
            let host = after_bracket[..end].to_string();
            let port_part = &after_bracket[end + 1..];
            let port = port_part
                .strip_prefix(':')
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(default_port);
            return (host, port);
        }
    }

    if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.trim().to_string(), port);
        }
    }

    (host_port.to_string(), default_port)
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "camera".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_device(
        id: &str,
        host: &str,
        port: u16,
        web_url: &str,
        protocol: DeviceProtocol,
    ) -> NvrDeviceConfig {
        NvrDeviceConfig {
            id: id.to_string(),
            name: format!("Sample {id}"),
            web_url: web_url.to_string(),
            host: host.to_string(),
            http_port: port,
            rtsp_port_override: None,
            username: "admin".to_string(),
            password: String::new(),
            enabled: true,
            protocol,
            remember_password: true,
            max_rtsp_streams: None,
        }
    }

    #[test]
    fn test_parse_web_url_variants() {
        assert_eq!(
            parse_web_url("http://192.168.1.101:81/Pages/login.htm"),
            ("192.168.1.101".to_string(), 81)
        );
        assert_eq!(
            parse_web_url("https://cam.example.com/login"),
            ("cam.example.com".to_string(), 443)
        );
        assert_eq!(
            parse_web_url("192.168.1.100:8080"),
            ("192.168.1.100".to_string(), 8080)
        );
        assert_eq!(
            parse_web_url("192.168.1.100"),
            ("192.168.1.100".to_string(), 80)
        );
        assert_eq!(
            parse_web_url("http://192.168.1.100/doc/page/login.asp"),
            ("192.168.1.100".to_string(), 80)
        );
    }

    #[test]
    fn test_detect_protocol_hint() {
        assert_eq!(
            detect_protocol_hint("http://192.168.1.100/doc/page/login.asp"),
            DeviceProtocol::HikvisionIsapi
        );
        assert_eq!(
            detect_protocol_hint("http://192.168.1.101:81/Pages/login.htm"),
            DeviceProtocol::TvtNvms9000
        );
        assert_eq!(
            detect_protocol_hint("http://192.168.1.102/cgi-bin/magicBox.cgi?action=getSystemInfo"),
            DeviceProtocol::DahuaCgi
        );
        assert_eq!(
            detect_protocol_hint("http://192.168.1.103:8080/onvif/device_service"),
            DeviceProtocol::Onvif
        );
        assert_eq!(
            detect_protocol_hint("http://192.168.1.100/login"),
            DeviceProtocol::Auto
        );
    }

    #[test]
    fn test_config_save_encrypts_and_respects_remember_flag() {
        let tmp_path = PathBuf::from("target/test_cfg_enc.json");
        let mut dev_keep = sample_device(
            "dev-1",
            "192.168.1.101",
            81,
            "http://192.168.1.101:81/Pages/login.htm",
            DeviceProtocol::TvtNvms9000,
        );
        dev_keep.password = "sample_secret_1".to_string();
        dev_keep.remember_password = true;

        let mut dev_forget = sample_device(
            "dev-2",
            "192.168.1.100",
            80,
            "http://192.168.1.100/doc/page/login.asp",
            DeviceProtocol::HikvisionIsapi,
        );
        dev_forget.password = "sample_secret_2".to_string();
        dev_forget.remember_password = false;

        let cfg = AppConfig {
            it_guide: ItConfigGuide::default(),
            schema_version: 5,
            devices: vec![dev_keep, dev_forget],
            custom_cameras: Vec::new(),
            snapshots_dir: "snapshots".to_string(),
            recordings_dir: "recordings".to_string(),
            view_session: None,
            auto_start_on_boot: false,
        };
        cfg.save_to(&tmp_path).expect("save_to failed");

        let raw = fs::read_to_string(&tmp_path).expect("read raw json");
        assert!(raw.contains("enc1:"), "Expected portable enc1 prefix in JSON");
        assert!(!raw.contains("sample_secret_1"), "Plaintext remembered password leaked!");
        assert!(!raw.contains("sample_secret_2"), "Unremembered password leaked!");

        let mut reloaded: AppConfig = serde_json::from_str(&raw).expect("parse json");
        let needs_resave = reloaded.decrypt_passwords_in_place();
        assert!(!needs_resave);
        assert_eq!(reloaded.devices[0].password, "sample_secret_1");
        assert_eq!(reloaded.devices[1].password, "");

        // Verify legacy dpapi: entry is decrypted cleanly and flagged for auto-upgrade to enc1:
        #[cfg(windows)]
        {
            reloaded.devices[0].password =
                crate::crypto::encrypt_dpapi("legacy_secret").expect("encrypt_dpapi");
            let needs_upgrade = reloaded.decrypt_passwords_in_place();
            assert!(needs_upgrade, "Expected dpapi entry to trigger auto-upgrade resave");
            assert_eq!(reloaded.devices[0].password, "legacy_secret");
        }
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn test_empty_default_config_and_empty_reload() {
        let def = AppConfig::default();
        assert_eq!(def.schema_version, 5);
        assert!(def.devices.is_empty());
        assert!(def.custom_cameras.is_empty());
        assert!(def.view_session.is_none());

        let tmp_path = PathBuf::from("target/test_cfg_empty.json");
        def.save_to(&tmp_path).expect("save empty config");
        let raw = fs::read_to_string(&tmp_path).expect("read empty json");
        let reloaded: AppConfig = serde_json::from_str(&raw).expect("parse empty json");
        assert!(reloaded.devices.is_empty());
        assert!(reloaded.custom_cameras.is_empty());
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn test_it_guide_serialized_and_tolerant_on_reload() {
        let tmp_path = PathBuf::from("target/test_cfg_guide.json");
        let cfg = AppConfig::default();
        cfg.save_to(&tmp_path).expect("save config with guide");
        let raw = fs::read_to_string(&tmp_path).expect("read raw json");
        assert!(raw.contains("\"_huong_dan_it\""));
        assert!(raw.contains("\"vi_du_devices\""));
        assert!(raw.contains("\"vi_du_custom_cameras\""));
        assert!(raw.contains("\"HikvisionIsapi\""));
        assert!(raw.contains("\"DahuaCgi\""));
        assert!(raw.contains("\"TvtNvms9000\""));
        assert!(raw.contains("\"Onvif\""));
        assert!(raw.contains("\"nhap_mat_khau_vao_day\""));

        let mut val: serde_json::Value = serde_json::from_str(&raw).expect("parse json value");
        for item in val["_huong_dan_it"]["vi_du_devices"].as_array().unwrap() {
            assert_eq!(item["password"].as_str(), Some("nhap_mat_khau_vao_day"));
        }
        for item in val["_huong_dan_it"]["vi_du_custom_cameras"].as_array().unwrap() {
            assert_eq!(item["password"].as_str(), Some("nhap_mat_khau_vao_day"));
        }
        val["_huong_dan_it"] = serde_json::Value::String("Ghi chú IT tùy chỉnh".to_string());
        let altered = serde_json::to_string(&val).expect("reserialize");
        let reloaded: AppConfig = serde_json::from_str(&altered).expect("reload altered guide");
        assert_eq!(reloaded.schema_version, 5);
        assert!(reloaded.devices.is_empty());
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn test_view_session_roundtrip_and_key_owner() {
        assert_eq!(camera_key_device_id("nvr-1:HIK-ANALOG-1"), "nvr-1");
        assert_eq!(camera_key_device_id("custom:cam-1"), "custom");
        assert_eq!(camera_key_device_id("single"), "single");

        let tmp_path = PathBuf::from("target/test_cfg_session.json");
        let session = ViewSessionConfig {
            grid_rows: 3,
            grid_cols: 3,
            selected_slot: 4,
            maximized_slot: Some(2),
            stream_profile: "Sub".to_string(),
            low_cpu: true,
            device_filter: Some("nvr-1".to_string()),
            window_maximized: true,
            slot_camera_keys: vec![
                Some("nvr-1:CH-1".to_string()),
                None,
                Some("custom:cam-9".to_string()),
            ],
        };
        let cfg = AppConfig {
            view_session: Some(session.clone()),
            ..AppConfig::default()
        };
        cfg.save_to(&tmp_path).expect("save session config");
        let raw = fs::read_to_string(&tmp_path).expect("read session json");
        let reloaded: AppConfig = serde_json::from_str(&raw).expect("parse session json");
        assert_eq!(reloaded.view_session, Some(session));

        // Backward compatibility when JSON has no view_session field
        let legacy_json = r#"{"schema_version":4,"devices":[],"custom_cameras":[]}"#;
        let legacy: AppConfig = serde_json::from_str(legacy_json).expect("parse legacy");
        assert!(legacy.view_session.is_none());
        assert!(!legacy.auto_start_on_boot);
        let _ = fs::remove_file(&tmp_path);
    }

    #[test]
    fn test_auto_start_on_boot_roundtrip_and_default() {
        let tmp_path = PathBuf::from("target/test_cfg_autostart.json");
        let cfg = AppConfig {
            auto_start_on_boot: true,
            ..AppConfig::default()
        };
        cfg.save_to(&tmp_path).expect("save autostart config");
        let raw = fs::read_to_string(&tmp_path).expect("read autostart json");
        assert!(raw.contains("\"auto_start_on_boot\": true"));
        let reloaded: AppConfig = serde_json::from_str(&raw).expect("parse autostart json");
        assert!(reloaded.auto_start_on_boot);
        let _ = fs::remove_file(&tmp_path);

        let legacy_json = r#"{"schema_version":5,"devices":[],"custom_cameras":[]}"#;
        let legacy: AppConfig = serde_json::from_str(legacy_json).expect("parse legacy");
        assert!(!legacy.auto_start_on_boot);
    }

    #[test]
    fn test_screen_grid_recommendations() {
        let cases = [
            (1024, 768, (4, 4)),
            (1366, 768, (4, 5)),
            (1600, 900, (5, 6)),
            (1920, 1080, (6, 7)),
            (2560, 1440, (8, 8)),
        ];
        for (w, h, want) in cases {
            let got = recommend_grid_for_area(w, h);
            assert_eq!(got, want, "for {w}x{h}");
            let (tw, th) = tile_size_for_grid(w, h, got.0, got.1);
            assert!(
                tw >= RECOMMENDED_MIN_TILE_W && th >= RECOMMENDED_MIN_TILE_H,
                "tile too small for {w}x{h}: {tw}x{th}"
            );
        }
        let (mr, mc) = max_readable_grid_for_area(1920, 1080);
        let (mtw, mth) = tile_size_for_grid(1920, 1080, mr, mc);
        assert!(mtw >= HARD_MIN_TILE_W && mth >= HARD_MIN_TILE_H);
    }

    #[test]
    fn test_hardware_camera_budget_tiers() {
        assert_eq!(compute_hardware_camera_budget(2, 2048, 900).0, 6);
        assert_eq!(compute_hardware_camera_budget(4, 4096, 2200).0, 16);
        assert_eq!(compute_hardware_camera_budget(12, 16384, 9000).0, 48);
        // Low free RAM dynamically limits even a 16-core PC
        assert_eq!(compute_hardware_camera_budget(16, 16384, 600).0, 10);
    }

    #[test]
    fn test_recommend_grid_combines_screen_and_hw() {
        assert_eq!(recommend_grid_for_area_and_hw(1920, 1080, 16), (4, 4));
        assert_eq!(recommend_grid_for_area_and_hw(1920, 1080, 6), (2, 3));
        assert_eq!(recommend_grid_for_area_and_hw(1920, 1080, 48), (6, 7));
    }

    #[test]
    fn test_system_resources_probe_live() {
        let hw = SystemResources::probe();
        println!(
            "LIVE HW PROBE: {} cores, RAM {}/{} MB ({}% used), tier='{}', max_cameras={}",
            hw.cpu_cores,
            hw.avail_ram_mb,
            hw.total_ram_mb,
            hw.memory_load_pct,
            hw.tier_label_vi,
            hw.max_cameras
        );
        assert!(hw.cpu_cores >= 1);
        assert!(hw.total_ram_mb >= 512);
        assert!(hw.max_cameras >= 1 && hw.max_cameras <= MAX_GRID_SLOTS);
    }

    #[test]
    fn test_effective_max_rtsp_streams() {
        let mut tvt = sample_device(
            "dev-tvt",
            "192.168.1.101",
            81,
            "http://192.168.1.101:81/Pages/login.htm",
            DeviceProtocol::TvtNvms9000,
        );
        assert_eq!(tvt.effective_max_rtsp_streams(None), 6);
        tvt.max_rtsp_streams = Some(4);
        assert_eq!(tvt.effective_max_rtsp_streams(None), 4);
        tvt.max_rtsp_streams = Some(50);
        assert_eq!(tvt.effective_max_rtsp_streams(None), 8);

        let mut hik = sample_device(
            "dev-hik",
            "192.168.1.100",
            80,
            "http://192.168.1.100/doc/page/login.asp",
            DeviceProtocol::HikvisionIsapi,
        );
        assert_eq!(hik.effective_max_rtsp_streams(None), 16);
        hik.max_rtsp_streams = Some(64);
        assert_eq!(hik.effective_max_rtsp_streams(None), 24);

        let dahua = sample_device(
            "dev-dh",
            "192.168.1.102",
            80,
            "http://192.168.1.102",
            DeviceProtocol::DahuaCgi,
        );
        assert_eq!(dahua.effective_max_rtsp_streams(None), 16);

        let mut onvif = sample_device(
            "dev-onvif",
            "192.168.1.103",
            8080,
            "http://192.168.1.103:8080/onvif/device_service",
            DeviceProtocol::Onvif,
        );
        assert_eq!(onvif.effective_max_rtsp_streams(None), 12);
        onvif.max_rtsp_streams = Some(64);
        assert_eq!(onvif.effective_max_rtsp_streams(None), 16);
    }

    #[test]
    fn test_corrupt_config_creates_backup_and_recovers() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "rustcam_corrupt_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let cfg_path = tmp_dir.join("cameras_config.json");
        fs::write(&cfg_path, "{ broken json !!!").unwrap();

        let (recovered, warning) = AppConfig::load_from_path_with_warning(&cfg_path);
        assert!(warning.is_some());
        assert_eq!(recovered.schema_version, 5);
        assert!(recovered.devices.is_empty());

        let has_bak = fs::read_dir(&tmp_dir)
            .unwrap()
            .flatten()
            .any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("cameras_config.corrupt_") && name.ends_with(".bak")
            });
        assert!(has_bak, "expected corrupt config backup file");

        let reloaded_json = fs::read_to_string(&cfg_path).unwrap();
        let _: AppConfig = serde_json::from_str(&reloaded_json).expect("valid recovered json");
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
