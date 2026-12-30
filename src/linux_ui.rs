use camera_app::config::{
    camera_key_device_id, detect_protocol_hint, parse_web_url, recommend_grid_for_area_and_hw,
    AppConfig, CustomCameraConfig, DeviceProtocol, NvrDeviceConfig, SystemResources,
    ViewSessionConfig, MAX_GRID_DIM, MAX_GRID_SLOTS,
};
use camera_app::decoder::DecodedFrame;
use camera_app::nvr::{self, PlaybackSearchResult, RecordingSegment};
use camera_app::nvms::{
    AddIpCameraRequest, CameraChannel, ChannelOsdConfig, MotionStatus, NvrFullState,
    RecordingStatus,
};
use camera_app::playback_worker::{PlaybackStatus, PlaybackWorkerHandle};
use camera_app::recorder::load_png_as_bgra;
use camera_app::stream_worker::{StreamStatus, StreamWorkerHandle};
use eframe::egui::{
    self, Align, Color32, ColorImage, FontData, FontDefinitions, FontFamily, Key, Layout, Pos2,
    Rect, RichText, Rounding, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const COL_BG_DARK: Color32 = Color32::from_rgb(15, 23, 42);
const COL_BG_PANEL: Color32 = Color32::from_rgb(22, 32, 52);
const COL_BG_TILE: Color32 = Color32::from_rgb(10, 15, 28);
const COL_TEXT_LIGHT: Color32 = Color32::from_rgb(226, 232, 240);
const COL_TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);
const COL_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const COL_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const COL_RED: Color32 = Color32::from_rgb(248, 113, 113);
const COL_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const COL_BORDER: Color32 = Color32::from_rgb(51, 65, 85);

const STATUS_TIMEOUT_SECS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    LiveView,
    Playback,
    CameraManager,
    SystemInfo,
    MediaLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamProfile {
    Auto,
    Sub,
    Main,
}

impl StreamProfile {
    fn use_main(self, rows: usize, cols: usize, allow_auto_quad_hd: bool) -> bool {
        let count = rows * cols;
        match self {
            StreamProfile::Sub => false,
            StreamProfile::Main => true,
            StreamProfile::Auto => count == 1 || (allow_auto_quad_hd && count <= 4),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            StreamProfile::Auto => "Auto",
            StreamProfile::Sub => "Sub",
            StreamProfile::Main => "Main",
        }
    }

    fn label_vi(self) -> &'static str {
        match self {
            StreamProfile::Auto => "Tự động (Auto - Mặc định)",
            StreamProfile::Sub => "Phụ (SD - Nhẹ)",
            StreamProfile::Main => "Chính (Full HD)",
        }
    }
}

#[derive(Debug, Clone)]
struct UnifiedCameraItem {
    key: String,
    device_id: String,
    name: String,
    short_name: String,
    sub_label: String,
    rtsp_main_url: String,
    rtsp_sub_url: String,
    sub_is_auto_derived: bool,
    username: String,
    password: String,
    online: bool,
    recording: RecordingStatus,
    motion: MotionStatus,
}

struct GridSlot {
    cam_item: Option<UnifiedCameraItem>,
    worker: Option<StreamWorkerHandle>,
    override_main: Option<bool>,
    texture: Option<TextureHandle>,
    rgba_scratch: Vec<u8>,
    cached_seq: u64,
    last_dims: (u32, u32),
}

impl GridSlot {
    fn empty() -> Self {
        Self {
            cam_item: None,
            worker: None,
            override_main: None,
            texture: None,
            rgba_scratch: Vec::new(),
            cached_seq: 0,
            last_dims: (0, 0),
        }
    }

    fn is_recording(&self) -> bool {
        self.worker
            .as_ref()
            .map(|w| w.is_recording())
            .unwrap_or(false)
    }

    fn pause_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            w.stop_async();
        }
        self.texture = None;
        self.cached_seq = 0;
    }

    fn clear(&mut self) {
        self.pause_worker();
        self.cam_item = None;
        self.override_main = None;
    }
}

struct MediaEntry {
    path: PathBuf,
    file_name: String,
    is_video: bool,
    size_bytes: u64,
    modified_str: String,
}

enum BgEvent {
    DeviceSynced {
        device_id: String,
        result: Result<(DeviceProtocol, NvrFullState), String>,
    },
    DeviceStatusPolled {
        device_id: String,
        result: Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String>,
    },
    ActionFinished {
        message: String,
        is_error: bool,
        refresh_device_id: Option<String>,
    },
    PlaybackSearched {
        result: Result<PlaybackSearchResult, String>,
    },
    OsdLoaded {
        dev: NvrDeviceConfig,
        guid: String,
        result: Result<ChannelOsdConfig, String>,
    },
    RtspTested {
        result: Result<String, String>,
    },
}

struct NvrDialogState {
    editing_id: Option<String>,
    name: String,
    web_url: String,
    rtsp_port: String,
    username: String,
    password: String,
    protocol: DeviceProtocol,
    remember_password: bool,
    error_msg: String,
}

struct CustomCamDialogState {
    editing_id: Option<String>,
    name: String,
    rtsp_main: String,
    rtsp_sub: String,
    username: String,
    password: String,
    group: String,
    remember_password: bool,
    testing: bool,
    test_msg: String,
    test_is_err: bool,
}

struct RenameOsdDialogState {
    dev: NvrDeviceConfig,
    guid: String,
    old_name: String,
    osd: ChannelOsdConfig,
    new_name: String,
    show_name: bool,
    show_time: bool,
}

struct AddIpDialogState {
    dev: NvrDeviceConfig,
    name: String,
    ip: String,
    port: String,
    manufacturer: String,
    username: String,
    password: String,
}

struct LoginPromptState {
    dev_id: String,
    dev_name: String,
    host: String,
    username: String,
    password: String,
    remember_password: bool,
}

enum ConfirmAction {
    DeleteNvr(String),
    DeleteCustomCam(String),
    DeleteIpChannel(NvrDeviceConfig, String, String),
    DeleteMedia(PathBuf),
    StopAllRecording,
    CloseRecordingTile(usize),
    RenameOsd {
        dev: NvrDeviceConfig,
        guid: String,
        new_name: String,
        osd: ChannelOsdConfig,
    },
    AddIp {
        dev: NvrDeviceConfig,
        req: AddIpCameraRequest,
    },
    ExitApp,
}

struct ConfirmDialog {
    title: String,
    body: String,
    action: ConfirmAction,
}

fn default_linux_data_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return p.join("rustcam-vms");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local").join("share").join("rustcam-vms");
    }
    PathBuf::from(".")
}

fn resolve_storage_dir(dir_str: &str) -> PathBuf {
    let p = Path::new(dir_str);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        default_linux_data_dir().join(p)
    }
}

fn short_host(host: &str) -> String {
    if let Some((_, last)) = host.rsplit_once('.') {
        if last.chars().all(|c| c.is_ascii_digit()) && host.split('.').count() == 4 {
            return format!(".{last}");
        }
    }
    host.to_string()
}

fn bgra_to_rgba_into(bgra: &[u8], out: &mut Vec<u8>) {
    out.resize(bgra.len(), 255);
    for (src, dst) in bgra.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
}

fn format_hms(total_sec: u32) -> String {
    let h = (total_sec / 3600) % 24;
    let m = (total_sec % 3600) / 60;
    let s = total_sec % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn shift_date_ymd(date_str: &str, delta_days: i64) -> String {
    if let Ok(d) = chrono::NaiveDate::parse_from_str(date_str.trim(), "%Y-%m-%d") {
        if let Some(nd) = d.checked_add_signed(chrono::Duration::days(delta_days)) {
            return nd.format("%Y-%m-%d").to_string();
        }
    }
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn open_with_xdg(path: &Path) {
    let _ = Command::new("xdg-open").arg(path).spawn();
}

fn configure_vietnamese_fonts(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    ];
    let mut fonts = FontDefinitions::default();
    for path in candidates {
        if let Ok(bytes) = fs::read(path) {
            fonts
                .font_data
                .insert("vn_sans".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "vn_sans".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("vn_sans".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn apply_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = COL_BG_DARK;
    visuals.window_fill = COL_BG_PANEL;
    visuals.extreme_bg_color = COL_BG_TILE;
    visuals.widgets.noninteractive.bg_fill = COL_BG_PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, COL_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, COL_TEXT_LIGHT);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 41, 59);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, COL_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, COL_TEXT_LIGHT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(45, 62, 90);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, COL_CYAN);
    visuals.widgets.active.bg_fill = Color32::from_rgb(14, 116, 144);
    visuals.selection.bg_fill = Color32::from_rgb(14, 116, 144);
    visuals.selection.stroke = Stroke::new(1.0_f32, COL_CYAN);
    ctx.set_visuals(visuals);
}

fn scan_media_dir(dir: &Path, is_video: bool, out: &mut Vec<MediaEntry>) {
    let ext_want = if is_video { "mp4" } else { "png" };
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case(ext_want))
            .unwrap_or(false)
        {
            let meta = entry.metadata().ok();
            let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified_str = meta
                .and_then(|m| m.modified().ok())
                .map(|t| {
                    let dt: chrono::DateTime<chrono::Local> = t.into();
                    dt.format("%Y-%m-%d %H:%M:%S").to_string()
                })
                .unwrap_or_default();
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            out.push(MediaEntry {
                path,
                file_name,
                is_video,
                size_bytes,
                modified_str,
            });
        }
    }
}

struct LinuxApp {
    config: AppConfig,
    device_states: HashMap<String, NvrFullState>,
    device_protocols: HashMap<String, DeviceProtocol>,
    device_errors: HashMap<String, String>,
    device_syncing: HashMap<String, bool>,
    device_sync_failures: HashMap<String, u32>,
    device_sync_retry_at: HashMap<String, Instant>,
    device_poll_locks: HashMap<String, Arc<AtomicBool>>,
    device_poll_failures: HashMap<String, u32>,
    device_poll_backoff_until: HashMap<String, Instant>,
    last_poll_at: Instant,
    last_retry_check: Instant,
    launched_at: Instant,

    active_tab: ActiveTab,
    grid_rows: usize,
    grid_cols: usize,
    auto_measured_grid: (usize, usize),
    hw_max_cameras: usize,
    prev_layout_before_max: Option<(usize, usize)>,
    maximized_slot: Option<usize>,
    selected_slot: usize,
    stream_profile: StreamProfile,
    low_cpu: Arc<AtomicBool>,
    slots: Vec<GridSlot>,
    live_device_filter: Option<String>,
    search_query: String,

    // Camera Manager
    selected_dev_id: Option<String>,
    selected_custom_id: Option<String>,

    // Playback
    pb_dev_id: Option<String>,
    pb_channel_idx: usize,
    pb_date: String,
    pb_segments: Vec<RecordingSegment>,
    pb_note: Option<String>,
    pb_searching: bool,
    pb_speed: f32,
    pb_worker: Option<PlaybackWorkerHandle>,
    pb_texture: Option<TextureHandle>,
    pb_rgba_scratch: Vec<u8>,
    pb_cached_seq: u64,
    pb_current_sec: Option<u32>,

    // Media library
    media_entries: Vec<MediaEntry>,
    media_selected: Option<usize>,
    media_preview_tex: Option<TextureHandle>,
    media_preview_rgba: Vec<u8>,

    // Restore state
    auto_started_initial: bool,
    pending_restore_slots: Vec<Option<String>>,
    initial_saved_slot_keys: Vec<Option<String>>,
    initial_saved_maximized: Option<usize>,
    restore_fallback_slots: Vec<(usize, String)>,
    pending_restore_maximized: Option<usize>,
    restore_in_progress: bool,
    restore_kept_count: usize,
    restore_replaced_count: usize,
    initial_login_prompts_done: bool,
    login_queue: Vec<LoginPromptState>,

    // Fullscreen & UI overlays
    is_fullscreen: bool,
    fullscreen_entered_at: Option<Instant>,
    fs_mouse_active_at: Option<Instant>,
    show_about: bool,
    status_msg: Option<(String, Instant)>,

    // Dialogs
    dlg_nvr: Option<NvrDialogState>,
    dlg_custom: Option<CustomCamDialogState>,
    dlg_rename_osd: Option<RenameOsdDialogState>,
    dlg_add_ip: Option<AddIpDialogState>,
    dlg_confirm: Option<ConfirmDialog>,

    session_saved: bool,
    allow_close: bool,
    shut_down: bool,
    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
}

impl LinuxApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_vietnamese_fonts(&cc.egui_ctx);
        apply_dark_theme(&cc.egui_ctx);

        let (mut config, cfg_warn) = AppConfig::load_with_warning();
        let launched_via_autostart = camera_app::autostart::is_launched_via_autostart();
        if config.auto_start_on_boot {
            let _ = camera_app::autostart::set_autostart_enabled(true);
        } else if camera_app::autostart::is_autostart_registered() {
            config.auto_start_on_boot = true;
            let _ = config.save();
            let _ = camera_app::autostart::set_autostart_enabled(true);
        }

        let hw = SystemResources::probe();
        let auto_grid = recommend_grid_for_area_and_hw(1014, 644, hw.max_cameras);
        let saved = config.view_session.clone();
        let (
            grid_rows,
            grid_cols,
            selected_slot,
            stream_profile,
            init_low_cpu,
            live_device_filter,
            pending_restore_slots,
            pending_restore_maximized,
            restore_in_progress,
            auto_started_initial,
            win_max,
        ) = if let Some(ref s) = saved {
            let r = s.grid_rows.clamp(1, MAX_GRID_DIM);
            let c = s.grid_cols.clamp(1, MAX_GRID_DIM);
            let max_cnt = (r * c).min(MAX_GRID_SLOTS);
            let prof = match s.stream_profile.as_str() {
                "Sub" => StreamProfile::Sub,
                "Main" => StreamProfile::Main,
                _ => StreamProfile::Auto,
            };
            let pending: Vec<Option<String>> = s.slot_camera_keys.iter().take(max_cnt).cloned().collect();
            let has_pending = pending.iter().any(|k| k.is_some());
            let pend_max = s.maximized_slot.filter(|&m| m < max_cnt);
            let force_boot_autoplay =
                !has_pending && (launched_via_autostart || config.auto_start_on_boot);
            (
                r,
                c,
                s.selected_slot.min(max_cnt.saturating_sub(1)),
                prof,
                s.low_cpu,
                s.device_filter.clone(),
                pending,
                pend_max,
                has_pending,
                !force_boot_autoplay,
                s.window_maximized,
            )
        } else {
            (
                2,
                2,
                0,
                StreamProfile::Auto,
                hw.max_cameras <= 9,
                None,
                Vec::new(),
                None,
                false,
                false,
                false,
            )
        };

        if win_max {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }

        let selected_dev_id = config.devices.first().map(|d| d.id.clone());
        let pb_dev_id = selected_dev_id.clone();
        let initial_saved_slot_keys = pending_restore_slots.clone();
        let initial_saved_maximized = pending_restore_maximized;
        let (bg_tx, bg_rx) = mpsc::channel();
        let mut slots = Vec::with_capacity(MAX_GRID_SLOTS);
        for _ in 0..MAX_GRID_SLOTS {
            slots.push(GridSlot::empty());
        }

        let mut app = Self {
            config,
            device_states: HashMap::new(),
            device_protocols: HashMap::new(),
            device_errors: HashMap::new(),
            device_syncing: HashMap::new(),
            device_sync_failures: HashMap::new(),
            device_sync_retry_at: HashMap::new(),
            device_poll_locks: HashMap::new(),
            device_poll_failures: HashMap::new(),
            device_poll_backoff_until: HashMap::new(),
            last_poll_at: Instant::now(),
            last_retry_check: Instant::now(),
            launched_at: Instant::now(),
            active_tab: ActiveTab::LiveView,
            grid_rows,
            grid_cols,
            auto_measured_grid: auto_grid,
            hw_max_cameras: hw.max_cameras,
            prev_layout_before_max: None,
            maximized_slot: None,
            selected_slot,
            stream_profile,
            low_cpu: Arc::new(AtomicBool::new(init_low_cpu)),
            slots,
            live_device_filter,
            search_query: String::new(),
            selected_dev_id,
            selected_custom_id: None,
            pb_dev_id,
            pb_channel_idx: 0,
            pb_date: chrono::Local::now().format("%Y-%m-%d").to_string(),
            pb_segments: Vec::new(),
            pb_note: None,
            pb_searching: false,
            pb_speed: 1.0,
            pb_worker: None,
            pb_texture: None,
            pb_rgba_scratch: Vec::new(),
            pb_cached_seq: 0,
            pb_current_sec: None,
            media_entries: Vec::new(),
            media_selected: None,
            media_preview_tex: None,
            media_preview_rgba: Vec::new(),
            auto_started_initial,
            pending_restore_slots,
            initial_saved_slot_keys,
            initial_saved_maximized,
            restore_fallback_slots: Vec::new(),
            pending_restore_maximized,
            restore_in_progress,
            restore_kept_count: 0,
            restore_replaced_count: 0,
            initial_login_prompts_done: false,
            login_queue: Vec::new(),
            is_fullscreen: false,
            fullscreen_entered_at: None,
            fs_mouse_active_at: None,
            show_about: false,
            status_msg: None,
            dlg_nvr: None,
            dlg_custom: None,
            dlg_rename_osd: None,
            dlg_add_ip: None,
            dlg_confirm: None,
            session_saved: false,
            allow_close: false,
            shut_down: false,
            bg_tx,
            bg_rx,
        };

        // Queue login prompts for remembered=false devices missing password
        for dev in &app.config.devices {
            if dev.enabled && dev.password.is_empty() {
                app.login_queue.push(LoginPromptState {
                    dev_id: dev.id.clone(),
                    dev_name: dev.name.clone(),
                    host: dev.host.clone(),
                    username: dev.username.clone(),
                    password: String::new(),
                    remember_password: dev.remember_password,
                });
            }
        }
        if app.login_queue.is_empty() {
            app.initial_login_prompts_done = true;
        }

        if let Some(w) = cfg_warn {
            app.set_status(&w);
        }
        let enabled_nvr = app.config.devices.iter().filter(|d| d.enabled).count();
        if app.config.devices.is_empty() && app.config.custom_cameras.is_empty() {
            app.set_status("Chưa có đầu ghi nào — vào tab 'Quản lí Camera' để thêm Đầu ghi hoặc Camera RTSP.");
        } else if enabled_nvr == 0 && !app.config.custom_cameras.is_empty() {
            if app.restore_in_progress {
                app.try_apply_pending_restore();
            } else if !app.auto_started_initial {
                app.auto_started_initial = true;
                app.play_first_n_cameras(app.grid_count());
            }
        } else if enabled_nvr > 0 {
            app.sync_all_devices();
            if app.restore_in_progress {
                app.set_status(&format!(
                    "Đang khôi phục lưới {}×{} và các kênh đã lưu...",
                    app.grid_cols, app.grid_rows
                ));
                app.try_apply_pending_restore();
            }
        }

        app
    }

    fn grid_count(&self) -> usize {
        (self.grid_rows * self.grid_cols).min(MAX_GRID_SLOTS)
    }

    fn allow_auto_quad_hd(&self) -> bool {
        self.hw_max_cameras >= 16 && !self.low_cpu.load(Ordering::Relaxed)
    }

    fn set_status(&mut self, msg: &str) {
        if msg.trim().is_empty() {
            self.status_msg = None;
        } else {
            self.status_msg = Some((msg.to_string(), Instant::now()));
        }
    }

    fn device_max_streams(&self, device_id: &str) -> usize {
        let hw_cap = self.hw_max_cameras.clamp(1, MAX_GRID_SLOTS);
        if device_id == "custom" {
            return hw_cap;
        }
        let resolved = self.device_protocols.get(device_id).copied();
        let proto_cap = self
            .config
            .devices
            .iter()
            .find(|d| d.id == device_id)
            .map(|d| d.effective_max_rtsp_streams(resolved))
            .unwrap_or(12);
        let ch_cap = self
            .device_states
            .get(device_id)
            .map(|st| st.channels.len())
            .filter(|&n| n > 0)
            .unwrap_or(MAX_GRID_SLOTS);
        proto_cap.min(ch_cap).min(hw_cap).max(1)
    }

    fn unified_cameras(&self) -> Vec<UnifiedCameraItem> {
        let mut items = Vec::new();
        let multi = self.config.devices.len() > 1;
        for dev in &self.config.devices {
            if let Some(state) = self.device_states.get(&dev.id) {
                let tag = short_host(&dev.host);
                for ch in &state.channels {
                    let name = if multi {
                        format!("[{tag}] {}", ch.name)
                    } else {
                        ch.name.clone()
                    };
                    items.push(UnifiedCameraItem {
                        key: format!("{}:{}", dev.id, ch.guid),
                        device_id: dev.id.clone(),
                        name,
                        short_name: ch.name.clone(),
                        sub_label: format!("CH{:02} {}", ch.channel_num, ch.chl_type.label_vi()),
                        rtsp_main_url: ch.rtsp_main_url.clone(),
                        rtsp_sub_url: ch.rtsp_sub_url.clone(),
                        sub_is_auto_derived: false,
                        username: dev.username.clone(),
                        password: dev.password.clone(),
                        online: ch.online,
                        recording: ch.recording_status.clone(),
                        motion: ch.motion_status.clone(),
                    });
                }
            }
        }
        for c in &self.config.custom_cameras {
            let (sub_url, auto_derived) = if !c.rtsp_sub_url.trim().is_empty() {
                (c.rtsp_sub_url.trim().to_string(), false)
            } else if let Some(s) = camera_app::rtsp::suggest_sub_stream_url(&c.rtsp_main_url) {
                (s, true)
            } else {
                (c.rtsp_main_url.clone(), false)
            };
            items.push(UnifiedCameraItem {
                key: format!("custom:{}", c.id),
                device_id: "custom".to_string(),
                name: c.name.clone(),
                short_name: c.name.clone(),
                sub_label: if c.group.trim().is_empty() {
                    "RTSP".to_string()
                } else {
                    c.group.clone()
                },
                rtsp_main_url: c.rtsp_main_url.clone(),
                rtsp_sub_url: sub_url,
                sub_is_auto_derived: auto_derived,
                username: c.username.clone(),
                password: c.password.clone(),
                online: true,
                recording: RecordingStatus::Off,
                motion: MotionStatus::NoSupport,
            });
        }
        items
    }

    fn sync_all_devices(&mut self) {
        let devs = self.config.devices.clone();
        for dev in devs {
            if !dev.enabled {
                continue;
            }
            if dev.password.is_empty() {
                self.device_errors
                    .insert(dev.id.clone(), "Chưa đăng nhập mật khẩu".to_string());
                continue;
            }
            self.sync_device(dev);
        }
    }

    fn sync_device(&mut self, dev: NvrDeviceConfig) {
        self.device_syncing.insert(dev.id.clone(), true);
        let tx = self.bg_tx.clone();
        thread::spawn(move || {
            let result = nvr::fetch_full_state(&dev);
            let _ = tx.send(BgEvent::DeviceSynced {
                device_id: dev.id,
                result,
            });
        });
    }

    fn poll_statuses(&mut self) {
        let now = Instant::now();
        let devs = self.config.devices.clone();
        for dev in devs {
            if !dev.enabled
                || !self.device_states.contains_key(&dev.id)
                || self.device_syncing.get(&dev.id).copied().unwrap_or(false)
            {
                continue;
            }
            if let Some(until) = self.device_poll_backoff_until.get(&dev.id) {
                if now < *until {
                    continue;
                }
            }
            let lock_flag = self
                .device_poll_locks
                .entry(dev.id.clone())
                .or_insert_with(|| Arc::new(AtomicBool::new(false)))
                .clone();
            if lock_flag
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                continue;
            }
            let resolved = self.device_protocols.get(&dev.id).copied();
            let tx = self.bg_tx.clone();
            thread::spawn(move || {
                let result = nvr::fetch_status_snapshot(&dev, resolved);
                let _ = tx.send(BgEvent::DeviceStatusPolled {
                    device_id: dev.id,
                    result,
                });
                lock_flag.store(false, Ordering::SeqCst);
            });
        }
    }

    fn process_bg_events(&mut self) {
        while let Ok(ev) = self.bg_rx.try_recv() {
            match ev {
                BgEvent::DeviceSynced { device_id, result } => {
                    self.device_syncing.insert(device_id.clone(), false);
                    match result {
                        Ok((protocol, state)) => {
                            let count = state.channels.len();
                            self.device_errors.remove(&device_id);
                            self.device_sync_failures.remove(&device_id);
                            self.device_sync_retry_at.remove(&device_id);
                            self.device_poll_failures.remove(&device_id);
                            self.device_poll_backoff_until.remove(&device_id);
                            self.device_protocols.insert(device_id.clone(), protocol);
                            self.device_states.insert(device_id.clone(), state);
                            if self.selected_dev_id.is_none() {
                                self.selected_dev_id = Some(device_id.clone());
                            }
                            if self.pb_dev_id.is_none() {
                                self.pb_dev_id = Some(device_id);
                            }
                            self.set_status(&format!("Đã đồng bộ {count} kênh camera."));
                            if !self.auto_started_initial && !self.restore_in_progress && count > 0 {
                                self.auto_started_initial = true;
                                self.play_first_n_cameras(self.grid_count());
                            } else if self.restore_in_progress {
                                self.try_apply_pending_restore();
                            }
                        }
                        Err(err) => {
                            let fails = self
                                .device_sync_failures
                                .entry(device_id.clone())
                                .and_modify(|c| *c = c.saturating_add(1))
                                .or_insert(1);
                            let boot_grace = self.launched_at.elapsed() < Duration::from_secs(60);
                            let wait_s = match (*fails, boot_grace) {
                                (1, true) => 4u64,
                                (2, true) => 8,
                                (1, false) => 15,
                                (2, false) => 30,
                                (3, _) => 30,
                                (4, _) => 60,
                                _ => 120,
                            };
                            self.device_sync_retry_at
                                .insert(device_id.clone(), Instant::now() + Duration::from_secs(wait_s));
                            self.device_errors
                                .insert(device_id, format!("Chưa kết nối được: {err}"));
                            self.set_status("Chưa kết nối được đầu ghi — sẽ tự thử lại.");
                            if self.restore_in_progress {
                                self.try_apply_pending_restore();
                            }
                        }
                    }
                }
                BgEvent::DeviceStatusPolled { device_id, result } => match result {
                    Ok((online_ids, statuses)) => {
                        self.device_poll_failures.remove(&device_id);
                        self.device_poll_backoff_until.remove(&device_id);
                        self.device_errors.remove(&device_id);
                        if let Some(state) = self.device_states.get_mut(&device_id) {
                            for ch in &mut state.channels {
                                let upper = ch.guid.to_uppercase();
                                if !online_ids.is_empty() {
                                    ch.online = online_ids.contains(&upper);
                                }
                                if let Some((motion, rec)) = statuses.get(&upper) {
                                    ch.motion_status = motion.clone();
                                    ch.recording_status = rec.clone();
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let fails = self
                            .device_poll_failures
                            .entry(device_id.clone())
                            .and_modify(|c| *c = c.saturating_add(1))
                            .or_insert(1);
                        let wait_s = match *fails {
                            1 => 60u64,
                            2 => 120,
                            _ => 240,
                        };
                        self.device_poll_backoff_until
                            .insert(device_id.clone(), Instant::now() + Duration::from_secs(wait_s));
                        if *fails >= 2 {
                            self.device_errors
                                .insert(device_id, format!("Mất kết nối tạm thời: {e}"));
                        }
                    }
                },
                BgEvent::ActionFinished {
                    message,
                    is_error: _,
                    refresh_device_id,
                } => {
                    self.set_status(&message);
                    if let Some(dev_id) = refresh_device_id {
                        if let Some(dev) = self.config.devices.iter().find(|d| d.id == dev_id).cloned()
                        {
                            self.sync_device(dev);
                        }
                    }
                }
                BgEvent::PlaybackSearched { result } => {
                    self.pb_searching = false;
                    match result {
                        Ok(res) => {
                            self.pb_date = res.date;
                            self.pb_segments = res.segments;
                            self.pb_note = res.note;
                            if let Some(ref note) = self.pb_note {
                                self.set_status(&note.replace('\n', " "));
                            } else {
                                self.set_status(&format!(
                                    "Tìm thấy {} đoạn ghi hình ngày {}.",
                                    self.pb_segments.len(),
                                    self.pb_date
                                ));
                            }
                        }
                        Err(e) => {
                            self.pb_segments.clear();
                            self.pb_note = Some(format!("Lỗi tìm bản ghi: {e}"));
                            self.set_status(&format!("Lỗi tìm bản ghi: {e}"));
                        }
                    }
                }
                BgEvent::OsdLoaded { dev, guid, result } => match result {
                    Ok(osd) => {
                        self.dlg_rename_osd = Some(RenameOsdDialogState {
                            dev,
                            guid,
                            old_name: osd.name.clone(),
                            new_name: osd.name.clone(),
                            show_name: osd.display_name,
                            show_time: osd.display_time,
                            osd,
                        });
                    }
                    Err(e) => {
                        self.set_status(&format!("Không đọc được cấu hình OSD: {e}"));
                    }
                },
                BgEvent::RtspTested { result } => {
                    if let Some(ref mut dlg) = self.dlg_custom {
                        dlg.testing = false;
                        match result {
                            Ok(msg) => {
                                dlg.test_msg = msg;
                                dlg.test_is_err = false;
                            }
                            Err(err) => {
                                dlg.test_msg = err;
                                dlg.test_is_err = true;
                            }
                        }
                    }
                }
            }
        }
    }

    fn start_camera_in_slot(&mut self, slot_idx: usize, cam: UnifiedCameraItem) {
        if slot_idx >= self.slots.len() {
            return;
        }
        let use_main = self.slots[slot_idx].override_main.unwrap_or_else(|| {
            if self.maximized_slot == Some(slot_idx) {
                match self.stream_profile {
                    StreamProfile::Auto | StreamProfile::Main => true,
                    StreamProfile::Sub => false,
                }
            } else {
                self.stream_profile
                    .use_main(self.grid_rows, self.grid_cols, self.allow_auto_quad_hd())
            }
        });
        let primary_url = if use_main || cam.rtsp_sub_url.is_empty() {
            cam.rtsp_main_url.clone()
        } else {
            cam.rtsp_sub_url.clone()
        };
        let fallback_url = if !use_main && cam.sub_is_auto_derived && primary_url != cam.rtsp_main_url
        {
            Some(cam.rtsp_main_url.clone())
        } else {
            None
        };
        let snap_dir = resolve_storage_dir(&self.config.snapshots_dir)
            .to_string_lossy()
            .into_owned();
        let rec_dir = resolve_storage_dir(&self.config.recordings_dir)
            .to_string_lossy()
            .into_owned();

        self.slots[slot_idx].pause_worker();
        let worker = StreamWorkerHandle::start_with_fallback(
            cam.key.clone(),
            cam.name.clone(),
            primary_url,
            fallback_url,
            if cam.username.is_empty() {
                None
            } else {
                Some(cam.username.clone())
            },
            if cam.password.is_empty() {
                None
            } else {
                Some(cam.password.clone())
            },
            use_main,
            snap_dir,
            rec_dir,
            Arc::clone(&self.low_cpu),
            None,
        );
        self.slots[slot_idx].cam_item = Some(cam);
        self.slots[slot_idx].worker = Some(worker);
    }

    fn assign_camera_to_selected_slot(&mut self, cam: UnifiedCameraItem) {
        self.cancel_pending_restore();
        let target = self
            .maximized_slot
            .unwrap_or(self.selected_slot)
            .min(self.grid_count().saturating_sub(1));
        let visible_count = self.grid_count().min(self.slots.len());

        let dup_idx = (0..visible_count).find(|&i| {
            i != target
                && self.slots[i].worker.is_some()
                && self.slots[i]
                    .cam_item
                    .as_ref()
                    .map(|c| c.key == cam.key)
                    .unwrap_or(false)
        });

        if let Some(d_idx) = dup_idx {
            let want_main = if self.maximized_slot == Some(target) {
                matches!(self.stream_profile, StreamProfile::Auto | StreamProfile::Main)
            } else {
                self.stream_profile
                    .use_main(self.grid_rows, self.grid_cols, self.allow_auto_quad_hd())
            };
            let reusable = self.slots[d_idx]
                .worker
                .as_ref()
                .map(|w| w.is_main_stream == want_main)
                .unwrap_or(false);
            if reusable {
                self.slots[target].clear();
                let worker = self.slots[d_idx].worker.take();
                let tex = self.slots[d_idx].texture.take();
                let seq = self.slots[d_idx].cached_seq;
                self.slots[target].cam_item = Some(cam.clone());
                self.slots[target].worker = worker;
                self.slots[target].texture = tex;
                self.slots[target].cached_seq = seq;
                self.slots[d_idx].clear();
            } else {
                self.slots[d_idx].clear();
                self.slots[target].override_main = None;
                self.start_camera_in_slot(target, cam.clone());
            }

            let displayed_keys: HashSet<String> = self.slots[..visible_count]
                .iter()
                .filter(|s| s.worker.is_some())
                .filter_map(|s| s.cam_item.as_ref().map(|c| c.key.clone()))
                .collect();
            let replacement = self.unified_cameras().into_iter().find(|c| {
                c.online && c.key != cam.key && !displayed_keys.contains(&c.key)
            });
            if let Some(rep) = replacement {
                let rep_name = rep.name.clone();
                self.slots[d_idx].override_main = None;
                self.start_camera_in_slot(d_idx, rep);
                self.set_status(&format!(
                    "Đã hiển thị '{}' tại ô {} (ô {} tự thay bằng '{}').",
                    cam.name,
                    target + 1,
                    d_idx + 1,
                    rep_name
                ));
            } else {
                self.set_status(&format!(
                    "Đã chuyển '{}' sang ô {}.",
                    cam.name,
                    target + 1
                ));
            }
            return;
        }

        self.slots[target].override_main = None;
        self.start_camera_in_slot(target, cam.clone());
        self.set_status(&format!("Đang hiển thị '{}' tại ô {}.", cam.name, target + 1));
    }

    fn switch_slot_stream(&mut self, slot_idx: usize, to_main: bool) {
        if let Some(cam) = self.slots.get(slot_idx).and_then(|s| s.cam_item.clone()) {
            self.slots[slot_idx].override_main = Some(to_main);
            self.start_camera_in_slot(slot_idx, cam);
        }
    }

    fn apply_stream_profile_to_active(&mut self) {
        if let Some(m) = self.maximized_slot {
            let use_main = !matches!(self.stream_profile, StreamProfile::Sub);
            let need = self
                .slots
                .get(m)
                .and_then(|s| s.worker.as_ref())
                .map(|w| w.is_main_stream != use_main)
                .unwrap_or(false);
            if need {
                self.switch_slot_stream(m, use_main);
            }
            return;
        }
        let use_main = self
            .stream_profile
            .use_main(self.grid_rows, self.grid_cols, self.allow_auto_quad_hd());
        let visible = self.grid_count().min(self.slots.len());
        for i in 0..visible {
            let need = self.slots[i]
                .worker
                .as_ref()
                .map(|w| w.is_main_stream != use_main)
                .unwrap_or(false);
            if need {
                self.switch_slot_stream(i, use_main);
            }
        }
    }

    fn set_layout(&mut self, rows: usize, cols: usize) {
        self.cancel_pending_restore();
        self.maximized_slot = None;
        self.prev_layout_before_max = None;
        self.grid_rows = rows.clamp(1, MAX_GRID_DIM);
        self.grid_cols = cols.clamp(1, MAX_GRID_DIM);
        let new_count = self.grid_count();
        for s in &mut self.slots[new_count..] {
            s.clear();
        }
        self.resume_visible_paused_slots();
        if new_count > 0 {
            self.selected_slot = self.selected_slot.min(new_count - 1);
        }
        if self.stream_profile == StreamProfile::Auto {
            self.apply_stream_profile_to_active();
        }
    }

    fn resume_visible_paused_slots(&mut self) {
        let indices: Vec<usize> = if let Some(m) = self.maximized_slot {
            vec![m]
        } else {
            (0..self.grid_count().min(self.slots.len())).collect()
        };
        let mut to_resume = Vec::new();
        for i in indices {
            if self.slots[i].worker.is_none() {
                if let Some(cam) = self.slots[i].cam_item.clone() {
                    to_resume.push((i, cam));
                }
            }
        }
        for (i, cam) in to_resume {
            self.slots[i].override_main = None;
            self.start_camera_in_slot(i, cam);
        }
    }

    fn toggle_maximize_slot(&mut self, idx: usize) {
        if self.maximized_slot == Some(idx) {
            self.maximized_slot = None;
            if let Some((r, c)) = self.prev_layout_before_max.take() {
                self.grid_rows = r;
                self.grid_cols = c;
            }
            if self.stream_profile == StreamProfile::Auto {
                let use_main = self
                    .stream_profile
                    .use_main(self.grid_rows, self.grid_cols, self.allow_auto_quad_hd());
                self.switch_slot_stream(idx, use_main);
            }
            self.resume_visible_paused_slots();
        } else {
            for i in 0..self.slots.len() {
                if i != idx && !self.slots[i].is_recording() && self.slots[i].worker.is_some() {
                    self.slots[i].pause_worker();
                }
            }
            self.prev_layout_before_max = Some((self.grid_rows, self.grid_cols));
            self.maximized_slot = Some(idx);
            self.selected_slot = idx;
            if self.stream_profile == StreamProfile::Auto {
                self.switch_slot_stream(idx, true);
            }
        }
    }

    fn play_first_n_cameras(&mut self, count: usize) {
        self.cancel_pending_restore();
        let filter = self.live_device_filter.as_deref();
        let mut cams: Vec<UnifiedCameraItem> = self
            .unified_cameras()
            .into_iter()
            .filter(|c| match filter {
                Some(id) => c.device_id == id,
                None => true,
            })
            .collect();
        cams.sort_by_key(|c| !c.online);
        let max_slots = count.min(self.slots.len());
        let mut per_dev_used: HashMap<String, usize> = HashMap::new();
        let mut selected = Vec::with_capacity(max_slots);
        for cam in cams {
            if selected.len() >= max_slots {
                break;
            }
            let cap = self.device_max_streams(&cam.device_id);
            let used = per_dev_used.get(&cam.device_id).copied().unwrap_or(0);
            if used >= cap {
                continue;
            }
            per_dev_used.insert(cam.device_id.clone(), used + 1);
            selected.push(cam);
        }
        let n = selected.len();
        for s in &mut self.slots[n..] {
            s.clear();
        }
        for (i, cam) in selected.into_iter().enumerate() {
            self.slots[i].override_main = None;
            self.start_camera_in_slot(i, cam);
        }
        self.set_status(&format!(
            "Đang phát {n} camera (lưới {}×{}).",
            self.grid_rows, self.grid_cols
        ));
    }

    fn stop_all_streams(&mut self) {
        self.cancel_pending_restore();
        for s in &mut self.slots {
            s.clear();
        }
        self.set_status("Đã dừng toàn bộ camera.");
    }

    fn cancel_pending_restore(&mut self) {
        self.pending_restore_slots.clear();
        self.initial_saved_slot_keys.clear();
        self.initial_saved_maximized = None;
        self.restore_fallback_slots.clear();
        self.pending_restore_maximized = None;
        self.restore_in_progress = false;
    }

    fn try_apply_pending_restore(&mut self) {
        if !self.restore_in_progress {
            return;
        }
        let all_cams = self.unified_cameras();
        let cam_by_key: HashMap<String, UnifiedCameraItem> = all_cams
            .iter()
            .cloned()
            .map(|c| (c.key.clone(), c))
            .collect();
        let visible_count = self.grid_count().min(self.slots.len());
        let mut per_dev_used: HashMap<String, usize> = HashMap::new();
        for s in &self.slots[..visible_count] {
            if s.worker.is_some() {
                if let Some(ref cam) = s.cam_item {
                    *per_dev_used.entry(cam.device_id.clone()).or_insert(0) += 1;
                }
            }
        }

        let pending_len = self.pending_restore_slots.len().min(visible_count);
        for i in 0..pending_len {
            let Some(key) = self.pending_restore_slots[i].clone() else {
                continue;
            };
            let owner = camera_key_device_id(&key).to_string();
            let (is_ready, is_dead) = if owner == "custom" {
                (true, false)
            } else if let Some(dev) = self.config.devices.iter().find(|d| d.id == owner && d.enabled)
            {
                if self.device_states.contains_key(&owner) {
                    (true, false)
                } else if self.device_syncing.get(&owner).copied().unwrap_or(false)
                    || (!self.initial_login_prompts_done && dev.password.is_empty())
                {
                    (false, false)
                } else {
                    (false, true)
                }
            } else {
                (false, true)
            };
            if !is_ready && !is_dead {
                continue;
            }
            self.pending_restore_slots[i] = None;
            if is_ready {
                if let Some(cam) = cam_by_key.get(&key) {
                    if cam.online {
                        let cap = self.device_max_streams(&cam.device_id);
                        let used = per_dev_used.get(&cam.device_id).copied().unwrap_or(0);
                        if used < cap {
                            per_dev_used.insert(cam.device_id.clone(), used + 1);
                            self.slots[i].override_main = None;
                            self.start_camera_in_slot(i, cam.clone());
                            self.restore_kept_count += 1;
                        }
                        continue;
                    }
                }
            }
            self.restore_fallback_slots.push((i, owner));
        }

        let any_syncing = self.config.devices.iter().any(|d| {
            d.enabled
                && (self.device_syncing.get(&d.id).copied().unwrap_or(false)
                    || (!self.initial_login_prompts_done && d.password.is_empty()))
        });
        let all_resolved = self
            .pending_restore_slots
            .iter()
            .take(visible_count)
            .all(|k| k.is_none());
        if !any_syncing && all_resolved {
            if !all_cams.iter().any(|c| c.online) && !self.initial_saved_slot_keys.is_empty() {
                self.pending_restore_slots = self.initial_saved_slot_keys.clone();
                self.restore_fallback_slots.clear();
                return;
            }
            let mut used_keys: HashSet<String> = self.slots[..visible_count]
                .iter()
                .filter(|s| s.worker.is_some())
                .filter_map(|s| s.cam_item.as_ref().map(|c| c.key.clone()))
                .collect();
            let fallbacks = std::mem::take(&mut self.restore_fallback_slots);
            for (idx, _) in fallbacks {
                if idx >= visible_count || self.slots[idx].worker.is_some() {
                    continue;
                }
                if let Some(cam) = all_cams.iter().find(|c| {
                    c.online
                        && !used_keys.contains(&c.key)
                        && per_dev_used.get(&c.device_id).copied().unwrap_or(0)
                            < self.device_max_streams(&c.device_id)
                }) {
                    used_keys.insert(cam.key.clone());
                    *per_dev_used.entry(cam.device_id.clone()).or_insert(0) += 1;
                    self.slots[idx].override_main = None;
                    self.start_camera_in_slot(idx, cam.clone());
                    self.restore_replaced_count += 1;
                }
            }
            if let Some(m) = self.pending_restore_maximized.take() {
                if m < visible_count && self.slots[m].worker.is_some() {
                    self.toggle_maximize_slot(m);
                }
            }
            self.restore_in_progress = false;
            self.pending_restore_slots.clear();
            if self.restore_kept_count + self.restore_replaced_count > 0 {
                self.initial_saved_slot_keys.clear();
                self.initial_saved_maximized = None;
            }
        }
    }

    fn save_view_session(&mut self, ctx: &egui::Context) {
        let (rows, cols) = self
            .prev_layout_before_max
            .unwrap_or((self.grid_rows, self.grid_cols));
        let visible_count = (rows * cols).min(self.slots.len());
        let mut keys = Vec::with_capacity(visible_count);
        for i in 0..visible_count {
            let k = if self.slots[i].worker.is_some()
                || (self.maximized_slot.is_some() && self.slots[i].cam_item.is_some())
            {
                self.slots[i].cam_item.as_ref().map(|c| c.key.clone())
            } else if let Some(Some(pk)) = self.pending_restore_slots.get(i) {
                Some(pk.clone())
            } else {
                None
            };
            keys.push(k);
        }
        while keys.last().map(|k| k.is_none()).unwrap_or(false) {
            keys.pop();
        }
        let mut max_slot = self.maximized_slot.filter(|&m| m < visible_count);
        if keys.is_empty() && !self.initial_saved_slot_keys.is_empty() {
            keys = self.initial_saved_slot_keys.clone();
            max_slot = self.initial_saved_maximized;
        }
        let win_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        self.config.view_session = Some(ViewSessionConfig {
            grid_rows: rows,
            grid_cols: cols,
            selected_slot: self.selected_slot.min(visible_count.saturating_sub(1)),
            maximized_slot: max_slot,
            stream_profile: self.stream_profile.as_str().to_string(),
            low_cpu: self.low_cpu.load(Ordering::Relaxed),
            device_filter: self.live_device_filter.clone(),
            window_maximized: win_max,
            slot_camera_keys: keys,
        });
        let _ = self.config.save();
        self.session_saved = true;
    }

    fn shutdown_all_sessions(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        let mut handles = Vec::new();
        if let Some(mut pb) = self.pb_worker.take() {
            pb.signal_stop();
            handles.push(thread::spawn(move || pb.stop_and_join()));
        }
        for s in &mut self.slots {
            if let Some(ref w) = s.worker {
                w.stop_async();
            }
        }
        for s in &mut self.slots {
            if let Some(mut w) = s.worker.take() {
                if let Some(jh) = w.take_join_handle_for_stop() {
                    handles.push(jh);
                }
            }
        }
        for dev in &self.config.devices {
            if dev.enabled && self.device_states.contains_key(&dev.id) {
                let d = dev.clone();
                let p = self.device_protocols.get(&dev.id).copied();
                handles.push(thread::spawn(move || nvr::logout_device(&d, p)));
            }
        }
        for h in handles {
            let _ = h.join();
        }
        camera_app::http_keepalive::close_all_pooled_connections();
    }

    fn stop_playback(&mut self) {
        if let Some(pb) = self.pb_worker.take() {
            pb.stop_async();
        }
        self.pb_texture = None;
        self.pb_cached_seq = 0;
        self.pb_current_sec = None;
    }

    fn start_playback_at(&mut self, start_sec: u32, end_sec: u32) {
        let Some(dev_id) = self.pb_dev_id.clone() else {
            return;
        };
        let Some(dev) = self.config.devices.iter().find(|d| d.id == dev_id).cloned() else {
            return;
        };
        let Some(state) = self.device_states.get(&dev_id) else {
            return;
        };
        let Some(ch) = state.channels.get(self.pb_channel_idx).cloned() else {
            return;
        };
        let resolved = self.device_protocols.get(&dev_id).copied();
        let rtsp_port = dev.effective_rtsp_port(Some(state.info.rtsp_port));
        let rtsp_url = match nvr::build_playback_rtsp_url(
            &dev,
            resolved,
            &ch,
            rtsp_port,
            &self.pb_date,
            start_sec,
            end_sec.max(start_sec + 1),
            &self.pb_segments,
        ) {
            Ok(u) => u,
            Err(e) => {
                self.set_status(&e);
                return;
            }
        };
        self.stop_playback();
        let snap_dir = resolve_storage_dir(&self.config.snapshots_dir)
            .to_string_lossy()
            .into_owned();
        let rec_dir = resolve_storage_dir(&self.config.recordings_dir)
            .to_string_lossy()
            .into_owned();
        self.pb_worker = Some(PlaybackWorkerHandle::start(
            ch.name,
            self.pb_date.clone(),
            start_sec,
            end_sec.max(start_sec + 1),
            rtsp_url,
            Some(dev.username),
            Some(dev.password),
            self.pb_speed,
            snap_dir,
            rec_dir,
            None,
        ));
    }

    fn refresh_media_library(&mut self) {
        self.media_entries.clear();
        let snap = resolve_storage_dir(&self.config.snapshots_dir);
        let rec = resolve_storage_dir(&self.config.recordings_dir);
        scan_media_dir(&snap, false, &mut self.media_entries);
        scan_media_dir(&rec, true, &mut self.media_entries);
        self.media_entries
            .sort_by(|a, b| b.modified_str.cmp(&a.modified_str));
        self.media_selected = None;
        self.media_preview_tex = None;
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.is_fullscreen = !self.is_fullscreen;
        if self.is_fullscreen {
            if self.pb_worker.is_some() {
                self.stop_playback();
            }
            self.active_tab = ActiveTab::LiveView;
            self.fullscreen_entered_at = Some(Instant::now());
            self.fs_mouse_active_at = Some(Instant::now());
        } else {
            self.fullscreen_entered_at = None;
            self.fs_mouse_active_at = None;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
    }

    fn recording_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_recording()).count()
            + usize::from(
                self.pb_worker
                    .as_ref()
                    .map(|w| w.is_recording())
                    .unwrap_or(false),
            )
    }

    fn sync_texture_from_frame(
        ctx: &egui::Context,
        tex_slot: &mut Option<TextureHandle>,
        rgba_scratch: &mut Vec<u8>,
        frame: &DecodedFrame,
        name: &str,
        fast_scale: bool,
    ) {
        bgra_to_rgba_into(&frame.bgra, rgba_scratch);
        let img = ColorImage::from_rgba_unmultiplied(
            [frame.width as usize, frame.height as usize],
            rgba_scratch,
        );
        let opts = if fast_scale {
            TextureOptions::NEAREST
        } else {
            TextureOptions::LINEAR
        };
        if let Some(ref mut tex) = tex_slot {
            tex.set(img, opts);
        } else {
            *tex_slot = Some(ctx.load_texture(name.to_owned(), img, opts));
        }
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("● RustCam VMS")
                    .color(COL_CYAN)
                    .strong()
                    .size(15.0),
            );
            ui.separator();
            for (tab, label) in [
                (ActiveTab::LiveView, "Xem trực tiếp"),
                (ActiveTab::Playback, "Xem lại"),
                (ActiveTab::CameraManager, "Quản lí Camera"),
                (ActiveTab::SystemInfo, "Hệ thống & HDD"),
                (ActiveTab::MediaLibrary, "Ảnh & Video"),
            ] {
                let selected = self.active_tab == tab;
                if ui.selectable_label(selected, label).clicked() && self.active_tab != tab {
                    if tab != ActiveTab::Playback && self.pb_worker.is_some() {
                        self.stop_playback();
                    }
                    self.active_tab = tab;
                    if tab == ActiveTab::MediaLibrary {
                        self.refresh_media_library();
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("? Thông tin").clicked() {
                    self.show_about = true;
                }
                if ui.button("Toàn màn hình (F11)").clicked() {
                    self.toggle_fullscreen(ctx);
                }
                if ui.button("Làm mới").clicked() {
                    self.sync_all_devices();
                    self.set_status("Đang đồng bộ lại đầu ghi...");
                }
                let enabled = self.config.devices.iter().filter(|d| d.enabled).count();
                let synced = self.device_states.len();
                let total_ch: usize = self.device_states.values().map(|s| s.channels.len()).sum();
                let online_ch: usize = self
                    .device_states
                    .values()
                    .flat_map(|s| s.channels.iter())
                    .filter(|c| c.online)
                    .count();
                let summary = if synced > 0 {
                    format!("{synced}/{enabled} Đầu ghi • {total_ch} kênh ({online_ch} Online)")
                } else if enabled == 0 {
                    "Chưa cấu hình đầu ghi".to_string()
                } else {
                    "Đang kết nối...".to_string()
                };
                ui.label(RichText::new(summary).color(COL_TEXT_MUTED).size(12.0));
            });
        });
    }

    fn render_live_tab(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if !self.is_fullscreen {
            egui::SidePanel::left("live_sidebar")
                .exact_width(250.0)
                .frame(egui::Frame::none().fill(COL_BG_PANEL).inner_margin(8.0))
                .show_inside(ui, |ui| {
                    ui.label("Đầu ghi / Nhóm:");
                    let current_filter_label = match &self.live_device_filter {
                        None => "Tất cả thiết bị".to_string(),
                        Some(id) if id == "custom" => "Camera RTSP riêng".to_string(),
                        Some(id) => self
                            .config
                            .devices
                            .iter()
                            .find(|d| &d.id == id)
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| id.clone()),
                    };
                    egui::ComboBox::from_id_source("live_dev_filter")
                        .width(230.0)
                        .selected_text(current_filter_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.live_device_filter,
                                None,
                                "Tất cả thiết bị",
                            );
                            for dev in &self.config.devices {
                                ui.selectable_value(
                                    &mut self.live_device_filter,
                                    Some(dev.id.clone()),
                                    &dev.name,
                                );
                            }
                            if !self.config.custom_cameras.is_empty() {
                                ui.selectable_value(
                                    &mut self.live_device_filter,
                                    Some("custom".to_string()),
                                    "Camera RTSP riêng",
                                );
                            }
                        });

                    ui.add_space(6.0);
                    ui.label("Tìm camera:");
                    ui.text_edit_singleline(&mut self.search_query);

                    ui.add_space(6.0);
                    ui.label("Chất lượng luồng:");
                    let old_prof = self.stream_profile;
                    egui::ComboBox::from_id_source("live_stream_prof")
                        .width(230.0)
                        .selected_text(self.stream_profile.label_vi())
                        .show_ui(ui, |ui| {
                            for p in [StreamProfile::Auto, StreamProfile::Sub, StreamProfile::Main] {
                                ui.selectable_value(&mut self.stream_profile, p, p.label_vi());
                            }
                        });
                    if self.stream_profile != old_prof {
                        self.apply_stream_profile_to_active();
                    }

                    ui.add_space(4.0);
                    let mut low_cpu_val = self.low_cpu.load(Ordering::Relaxed);
                    if ui
                        .checkbox(&mut low_cpu_val, "Chế độ tiết kiệm CPU (máy yếu)")
                        .changed()
                    {
                        self.low_cpu.store(low_cpu_val, Ordering::Relaxed);
                        for s in &mut self.slots {
                            if let Some(ref w) = s.worker {
                                w.set_low_cpu(low_cpu_val);
                            }
                            if self.stream_profile == StreamProfile::Auto {
                                s.override_main = None;
                            }
                        }
                        if self.stream_profile == StreamProfile::Auto {
                            self.apply_stream_profile_to_active();
                        }
                    }

                    let mut auto_start_val = self.config.auto_start_on_boot;
                    if ui
                        .checkbox(&mut auto_start_val, "Tự bật xem khi mở máy")
                        .on_hover_text(
                            "Tự động mở RustCam VMS khi đăng nhập Linux (~/.config/autostart/rustcam-vms.desktop) và phát camera.",
                        )
                        .changed()
                    {
                        match camera_app::autostart::set_autostart_enabled(auto_start_val) {
                            Ok(()) => {
                                self.config.auto_start_on_boot = auto_start_val;
                                let _ = self.config.save();
                                self.set_status(if auto_start_val {
                                    "Đã bật tự động mở và phát camera khi đăng nhập."
                                } else {
                                    "Đã tắt tự động mở khi đăng nhập."
                                });
                            }
                            Err(e) => {
                                self.set_status(&e);
                            }
                        }
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for (r, c, lbl) in [(1, 1, "1×1"), (2, 2, "2×2"), (3, 3, "3×3"), (4, 4, "4×4")]
                        {
                            let active = self.grid_rows == r && self.grid_cols == c && self.maximized_slot.is_none();
                            if ui.selectable_label(active, lbl).clicked() {
                                self.set_layout(r, c);
                            }
                        }
                        let (ar, ac) = self.auto_measured_grid;
                        if !matches!((ar, ac), (1, 1) | (2, 2) | (3, 3) | (4, 4)) {
                            let active = self.grid_rows == ar && self.grid_cols == ac;
                            if ui.selectable_label(active, format!("{ac}×{ar}")).clicked() {
                                self.set_layout(ar, ac);
                            }
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let play_lbl = format!("Phát tất cả ({})", self.grid_count());
                        if ui.button(play_lbl).clicked() {
                            self.maximized_slot = None;
                            self.play_first_n_cameras(self.grid_count());
                        }
                        if ui.button("Dừng tất cả").clicked() {
                            let rec_cnt = self.slots.iter().filter(|s| s.is_recording()).count();
                            if rec_cnt > 0 {
                                self.dlg_confirm = Some(ConfirmDialog {
                                    title: "Xác nhận dừng tất cả".to_string(),
                                    body: format!(
                                        "Hiện có {rec_cnt} camera đang ghi hình MP4. Bạn chắc chắn muốn dừng tất cả?"
                                    ),
                                    action: ConfirmAction::StopAllRecording,
                                });
                            } else {
                                self.stop_all_streams();
                            }
                        }
                    });

                    ui.separator();
                    let q = self.search_query.trim().to_lowercase();
                    let filter = self.live_device_filter.as_deref();
                    let active_keys: HashSet<String> = self
                        .slots
                        .iter()
                        .filter(|s| s.worker.is_some())
                        .filter_map(|s| s.cam_item.as_ref().map(|c| c.key.clone()))
                        .collect();
                    let cams: Vec<UnifiedCameraItem> = self
                        .unified_cameras()
                        .into_iter()
                        .filter(|c| filter.map(|id| c.device_id == id).unwrap_or(true))
                        .filter(|c| {
                            q.is_empty()
                                || c.name.to_lowercase().contains(&q)
                                || c.sub_label.to_lowercase().contains(&q)
                        })
                        .collect();

                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for cam in cams {
                            let viewing = active_keys.contains(&cam.key);
                            let st_color = if viewing {
                                COL_CYAN
                            } else if cam.online {
                                COL_GREEN
                            } else {
                                COL_TEXT_MUTED
                            };
                            let badge = if viewing {
                                "Đang xem"
                            } else if cam.online {
                                "Online"
                            } else {
                                "Offline"
                            };
                            let row_res = ui.horizontal(|ui| {
                                let clicked = ui
                                    .selectable_label(false, RichText::new(&cam.name).size(12.5))
                                    .clicked();
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(badge).color(st_color).size(11.0));
                                });
                                clicked
                            });
                            if row_res.inner {
                                self.assign_camera_to_selected_slot(cam);
                            }
                        }
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK).inner_margin(4.0))
            .show_inside(ui, |ui| {
                let snap_dir = resolve_storage_dir(&self.config.snapshots_dir);
                let rec_dir = resolve_storage_dir(&self.config.recordings_dir);
                let active_idx = self.maximized_slot.unwrap_or(self.selected_slot);

                if !self.is_fullscreen {
                    ui.horizontal(|ui| {
                        let is_rec = self
                            .slots
                            .get(active_idx)
                            .map(|s| s.is_recording())
                            .unwrap_or(false);
                        if ui
                            .button("Chụp ảnh")
                            .on_hover_text(format!("Chụp ảnh PNG\nVị trí lưu: {}", snap_dir.display()))
                            .clicked()
                        {
                            if let Some(w) = self.slots.get(active_idx).and_then(|s| s.worker.as_ref())
                            {
                                w.request_snapshot();
                                self.set_status("Đang chụp ảnh...");
                            }
                        }
                        let rec_lbl = if is_rec { "Dừng ghi MP4" } else { "Ghi hình MP4" };
                        if ui
                            .button(rec_lbl)
                            .on_hover_text(format!("Ghi hình MP4\nVị trí lưu: {}", rec_dir.display()))
                            .clicked()
                        {
                            if let Some(w) = self.slots.get(active_idx).and_then(|s| s.worker.as_ref())
                            {
                                let on = w.toggle_recording();
                                self.set_status(if on {
                                    "Bắt đầu ghi hình MP4..."
                                } else {
                                    "Đang lưu file MP4..."
                                });
                            }
                        }
                        if ui.button("Đổi HD / SD").clicked() {
                            if let Some(cur_main) = self
                                .slots
                                .get(active_idx)
                                .and_then(|s| s.worker.as_ref())
                                .map(|w| w.is_main_stream)
                            {
                                self.switch_slot_stream(active_idx, !cur_main);
                            }
                        }
                        if ui.button("Phóng to / Thu nhỏ").clicked() {
                            self.toggle_maximize_slot(active_idx);
                        }
                        if ui.button("Đóng ô").clicked() {
                            if self
                                .slots
                                .get(active_idx)
                                .map(|s| s.is_recording())
                                .unwrap_or(false)
                            {
                                self.dlg_confirm = Some(ConfirmDialog {
                                    title: "Xác nhận đóng ô đang ghi hình".to_string(),
                                    body: format!(
                                        "Ô {} đang ghi hình MP4. Bạn chắc chắn muốn đóng ô này?",
                                        active_idx + 1
                                    ),
                                    action: ConfirmAction::CloseRecordingTile(active_idx),
                                });
                            } else if let Some(s) = self.slots.get_mut(active_idx) {
                                s.clear();
                            }
                        }
                        ui.label(
                            RichText::new("Nhấp đúp ô video để phóng to / thu nhỏ")
                                .color(COL_TEXT_MUTED)
                                .size(11.5),
                        );
                    });
                    ui.add_space(4.0);
                }

                let avail = ui.available_rect_before_wrap();
                let (rows, cols) = if self.maximized_slot.is_some() {
                    (1, 1)
                } else {
                    (self.grid_rows, self.grid_cols)
                };
                let gap = if rows * cols > 16 { 2.0 } else { 4.0 };
                let cell_w = ((avail.width() - gap * (cols as f32 - 1.0)) / cols as f32).max(20.0);
                let cell_h = ((avail.height() - gap * (rows as f32 - 1.0)) / rows as f32).max(20.0);
                let fast_scale = self.low_cpu.load(Ordering::Relaxed) || (rows * cols > 9);

                let painter = ui.painter().clone();
                for r in 0..rows {
                    for c in 0..cols {
                        let slot_idx = self.maximized_slot.unwrap_or(r * cols + c);
                        let min = Pos2::new(
                            avail.left() + c as f32 * (cell_w + gap),
                            avail.top() + r as f32 * (cell_h + gap),
                        );
                        let rect = Rect::from_min_size(min, Vec2::new(cell_w, cell_h));
                        let resp = ui.interact(
                            rect,
                            egui::Id::new(("grid_tile", slot_idx)),
                            Sense::click(),
                        );

                        if resp.clicked() {
                            self.selected_slot = slot_idx;
                        }
                        if resp.double_clicked() {
                            self.toggle_maximize_slot(slot_idx);
                        }

                        // Render tile content
                        painter.rect_filled(rect, Rounding::ZERO, COL_BG_TILE);

                        let mut is_motion = false;
                        let mut is_rec = false;
                        let mut is_main = false;
                        let mut has_worker = false;
                        let mut hud_text = String::new();
                        let mut status_text: Option<(String, Color32)> = None;
                        let mut toast_text: Option<String> = None;

                        if let Some(slot) = self.slots.get_mut(slot_idx) {
                            if let Some(ref w) = slot.worker {
                                has_worker = true;
                                is_main = w.is_main_stream;
                                let px_w = (rect.width() * ctx.pixels_per_point()).round() as u32;
                                let px_h = (rect.height() * ctx.pixels_per_point()).round() as u32;
                                w.set_target_view_size(px_w, px_h);
                                let mut fetched_frame: Option<(Arc<DecodedFrame>, u64)> = None;
                                if let Ok(sh) = w.shared.try_lock() {
                                    is_rec = sh.is_recording;
                                    if sh.frame_seq != slot.cached_seq {
                                        if let Some(ref f) = sh.latest_frame {
                                            fetched_frame = Some((Arc::clone(f), sh.frame_seq));
                                        }
                                    }
                                    let dims = if sh.metrics.width > 0 && sh.metrics.height > 0 {
                                        slot.last_dims = (sh.metrics.width, sh.metrics.height);
                                        slot.last_dims
                                    } else {
                                        slot.last_dims
                                    };
                                    hud_text = format!(
                                        "{} [{}] {}×{} {:.1}fps {}kbps",
                                        w.cam_name,
                                        if is_main { "HD" } else { "SD" },
                                        dims.0,
                                        dims.1,
                                        sh.metrics.fps,
                                        sh.metrics.bitrate_kbps
                                    );
                                    if let Some((ref msg, ts)) = sh.last_message {
                                        if ts.elapsed() < Duration::from_secs(4) {
                                            toast_text = Some(msg.clone());
                                        }
                                    }
                                    match &sh.status {
                                        StreamStatus::Streaming => {}
                                        StreamStatus::Connecting => {
                                            status_text = Some((
                                                format!("Đang kết nối {}...", w.cam_name),
                                                COL_TEXT_MUTED,
                                            ));
                                        }
                                        StreamStatus::Reconnecting => {
                                            status_text = Some((
                                                format!("Đang kết nối lại {}...", w.cam_name),
                                                COL_AMBER,
                                            ));
                                        }
                                        StreamStatus::Error(e) => {
                                            status_text = Some((format!("Lỗi: {e}"), COL_RED));
                                        }
                                        StreamStatus::Stopped => {
                                            status_text =
                                                Some(("Đã dừng".to_string(), COL_TEXT_MUTED));
                                        }
                                    }
                                }
                                if let Some((frame, seq)) = fetched_frame {
                                    Self::sync_texture_from_frame(
                                        ctx,
                                        &mut slot.texture,
                                        &mut slot.rgba_scratch,
                                        &frame,
                                        &format!("slot_{slot_idx}"),
                                        fast_scale,
                                    );
                                    slot.cached_seq = seq;
                                }
                            }
                            if let Some(ref cam) = slot.cam_item {
                                is_motion = matches!(cam.motion, MotionStatus::Alarming);
                            }
                            if let Some(ref tex) = slot.texture {
                                let ts = tex.size_vec2();
                                let src_aspect = (ts.x / ts.y.max(1.0)).max(0.01);
                                let dst_aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
                                let (dw, dh) = if dst_aspect > src_aspect {
                                    (rect.height() * src_aspect, rect.height())
                                } else {
                                    (rect.width(), rect.width() / src_aspect)
                                };
                                let img_rect = Rect::from_center_size(rect.center(), Vec2::new(dw, dh));
                                painter.image(
                                    tex.id(),
                                    img_rect,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                        }

                        if let Some((txt, col)) = status_text {
                            if self.slots.get(slot_idx).and_then(|s| s.texture.as_ref()).is_none() {
                                painter.text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    txt,
                                    egui::FontId::proportional(12.5),
                                    col,
                                );
                            }
                        } else if !has_worker {
                            painter.text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                format!("Ô {} — Chọn camera bên trái", slot_idx + 1),
                                egui::FontId::proportional(12.0),
                                COL_TEXT_MUTED,
                            );
                        }

                        if has_worker && !hud_text.is_empty() {
                            let hud_rect =
                                Rect::from_min_size(rect.min, Vec2::new(rect.width(), 20.0));
                            painter.rect_filled(
                                hud_rect,
                                Rounding::ZERO,
                                Color32::from_rgba_unmultiplied(10, 15, 28, 190),
                            );
                            painter.text(
                                Pos2::new(rect.left() + 6.0, rect.top() + 10.0),
                                egui::Align2::LEFT_CENTER,
                                hud_text,
                                egui::FontId::proportional(11.0),
                                COL_TEXT_LIGHT,
                            );
                            if is_rec {
                                painter.text(
                                    Pos2::new(rect.right() - 6.0, rect.top() + 10.0),
                                    egui::Align2::RIGHT_CENTER,
                                    "● REC",
                                    egui::FontId::proportional(11.0),
                                    COL_RED,
                                );
                            }
                        }
                        if let Some(msg) = toast_text {
                            let tr = Rect::from_min_max(
                                Pos2::new(rect.left() + 6.0, rect.bottom() - 24.0),
                                Pos2::new(rect.right() - 6.0, rect.bottom() - 4.0),
                            );
                            painter.rect_filled(
                                tr,
                                Rounding::same(3.0),
                                Color32::from_rgba_unmultiplied(10, 15, 28, 210),
                            );
                            painter.text(
                                tr.center(),
                                egui::Align2::CENTER_CENTER,
                                msg,
                                egui::FontId::proportional(11.0),
                                COL_GREEN,
                            );
                        }

                        let border_col = if self.selected_slot == slot_idx {
                            COL_CYAN
                        } else if is_motion {
                            COL_AMBER
                        } else {
                            COL_BORDER
                        };
                        painter.rect_stroke(rect, Rounding::ZERO, Stroke::new(if self.selected_slot == slot_idx { 2.0_f32 } else { 1.0_f32 }, border_col));

                        // Context menu (right-click)
                        resp.context_menu(|ui| {
                            if ui
                                .button(if self.is_fullscreen {
                                    "Thoát toàn màn hình (ESC / F11)"
                                } else {
                                    "Toàn màn hình (F11)"
                                })
                                .clicked()
                            {
                                self.toggle_fullscreen(ctx);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .button(if self.maximized_slot.is_some() {
                                    "Thu nhỏ về khung lưới"
                                } else {
                                    "Phóng to ô này"
                                })
                                .clicked()
                            {
                                self.toggle_maximize_slot(slot_idx);
                                ui.close_menu();
                            }
                            if has_worker {
                                if ui
                                    .button(if is_main {
                                        "Chuyển sang luồng Phụ (SD)"
                                    } else {
                                        "Chuyển sang luồng Chính (HD)"
                                    })
                                    .clicked()
                                {
                                    self.switch_slot_stream(slot_idx, !is_main);
                                    ui.close_menu();
                                }
                                if ui.button("Chụp ảnh PNG").clicked() {
                                    if let Some(w) = self.slots.get(slot_idx).and_then(|s| s.worker.as_ref()) {
                                        w.request_snapshot();
                                    }
                                    ui.close_menu();
                                }
                                if ui
                                    .button(if is_rec { "Dừng ghi hình MP4" } else { "Ghi hình MP4" })
                                    .clicked()
                                {
                                    if let Some(w) = self.slots.get(slot_idx).and_then(|s| s.worker.as_ref()) {
                                        w.toggle_recording();
                                    }
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui.button("Đóng ô camera này").clicked() {
                                    if let Some(s) = self.slots.get_mut(slot_idx) {
                                        s.clear();
                                    }
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                }

                // Fullscreen floating exit button on mouse movement / top edge hover
                if self.is_fullscreen {
                    let moved = ctx.input(|i| i.pointer.delta().length_sq() > 1.0);
                    let pointer_y = ctx.input(|i| i.pointer.hover_pos().map(|p| p.y).unwrap_or(999.0));
                    if moved {
                        self.fs_mouse_active_at = Some(Instant::now());
                    }
                    let show_btn = pointer_y <= 64.0
                        || self
                            .fs_mouse_active_at
                            .map(|t| t.elapsed() < Duration::from_millis(3500))
                            .unwrap_or(false)
                        || self
                            .fullscreen_entered_at
                            .map(|t| t.elapsed() < Duration::from_secs(4))
                            .unwrap_or(false);
                    if show_btn {
                        egui::Area::new(egui::Id::new("fs_exit_btn"))
                            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 12.0))
                            .show(ctx, |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("✕  Thoát toàn màn hình")
                                                .color(Color32::WHITE)
                                                .strong(),
                                        )
                                        .fill(Color32::from_rgba_unmultiplied(15, 23, 42, 225))
                                        .stroke(Stroke::new(1.5_f32, COL_CYAN)),
                                    )
                                    .clicked()
                                {
                                    self.toggle_fullscreen(ctx);
                                }
                            });
                    }
                }
            });
    }

    fn render_playback_tab(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        egui::SidePanel::left("pb_sidebar")
            .exact_width(276.0)
            .frame(egui::Frame::none().fill(COL_BG_PANEL).inner_margin(8.0))
            .show_inside(ui, |ui| {
                ui.label("Đầu ghi:");
                let dev_label = self
                    .pb_dev_id
                    .as_ref()
                    .and_then(|id| self.config.devices.iter().find(|d| &d.id == id))
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| "Chọn đầu ghi".to_string());
                let mut pb_dev_changed = false;
                egui::ComboBox::from_id_source("pb_dev_combo")
                    .width(256.0)
                    .selected_text(dev_label)
                    .show_ui(ui, |ui| {
                        for dev in &self.config.devices {
                            if ui
                                .selectable_value(&mut self.pb_dev_id, Some(dev.id.clone()), &dev.name)
                                .clicked()
                            {
                                pb_dev_changed = true;
                            }
                        }
                    });
                if pb_dev_changed {
                    self.pb_channel_idx = 0;
                    self.pb_segments.clear();
                    self.stop_playback();
                }

                ui.add_space(6.0);
                ui.label("Kênh camera:");
                let channels: Vec<CameraChannel> = self
                    .pb_dev_id
                    .as_ref()
                    .and_then(|id| self.device_states.get(id))
                    .map(|st| st.channels.clone())
                    .unwrap_or_default();
                let ch_label = channels
                    .get(self.pb_channel_idx)
                    .map(|c| format!("CH{:02} - {}", c.channel_num, c.name))
                    .unwrap_or_else(|| "Không có kênh".to_string());
                egui::ComboBox::from_id_source("pb_chl_combo")
                    .width(256.0)
                    .selected_text(ch_label)
                    .show_ui(ui, |ui| {
                        for (idx, ch) in channels.iter().enumerate() {
                            ui.selectable_value(
                                &mut self.pb_channel_idx,
                                idx,
                                format!("CH{:02} - {}", ch.channel_num, ch.name),
                            );
                        }
                    });

                ui.add_space(6.0);
                ui.label("Ngày xem lại (YYYY-MM-DD):");
                ui.horizontal(|ui| {
                    if ui.button("<").clicked() {
                        self.pb_date = shift_date_ymd(&self.pb_date, -1);
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.pb_date).desired_width(160.0));
                    if ui.button(">").clicked() {
                        self.pb_date = shift_date_ymd(&self.pb_date, 1);
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.pb_searching, egui::Button::new("Tìm bản ghi"))
                        .clicked()
                    {
                        if let Some(dev_id) = self.pb_dev_id.clone() {
                            if let Some(dev) = self.config.devices.iter().find(|d| d.id == dev_id).cloned()
                            {
                                if let Some(ch) = channels.get(self.pb_channel_idx).cloned() {
                                    let resolved = self.device_protocols.get(&dev_id).copied();
                                    let rtsp_port = self
                                        .device_states
                                        .get(&dev_id)
                                        .map(|s| dev.effective_rtsp_port(Some(s.info.rtsp_port)))
                                        .unwrap_or_else(|| dev.effective_rtsp_port(None));
                                    let date = self.pb_date.trim().to_string();
                                    let tx = self.bg_tx.clone();
                                    self.pb_searching = true;
                                    self.set_status("Đang tìm bản ghi...");
                                    thread::spawn(move || {
                                        let result = nvr::search_recordings(
                                            &dev, resolved, &ch, &date, rtsp_port,
                                        );
                                        let _ = tx.send(BgEvent::PlaybackSearched { result });
                                    });
                                }
                            }
                        }
                    }
                    if ui.button("Mở Web").clicked() {
                        if let Some(url) = self
                            .pb_dev_id
                            .as_ref()
                            .and_then(|id| self.config.devices.iter().find(|d| &d.id == id))
                            .map(|d| d.web_url.clone())
                        {
                            let _ = Command::new("xdg-open").arg(url).spawn();
                        }
                    }
                });

                ui.separator();
                ui.label("Danh sách bản ghi:");
                let segs = self.pb_segments.clone();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for seg in segs {
                        let lbl = format!("{} – {} ({})", seg.start_time_str, seg.end_time_str, seg.record_type);
                        if ui.selectable_label(false, lbl).clicked() {
                            self.start_playback_at(seg.start_sec, seg.end_sec);
                        }
                    }
                    if let Some(ref note) = self.pb_note {
                        ui.add_space(6.0);
                        ui.label(RichText::new(note).color(COL_AMBER).size(11.5));
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK).inner_margin(6.0))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    let is_paused = self.pb_worker.as_ref().map(|w| w.is_paused()).unwrap_or(false);
                    let is_rec = self.pb_worker.as_ref().map(|w| w.is_recording()).unwrap_or(false);
                    if ui
                        .button(if is_paused { "Tiếp tục" } else { "Tạm dừng" })
                        .clicked()
                    {
                        if let Some(ref w) = self.pb_worker {
                            w.toggle_pause();
                        }
                    }
                    if ui.button("Dừng").clicked() {
                        self.stop_playback();
                    }
                    if ui.button("-30s").clicked() {
                        if let Some(cur) = self.pb_current_sec {
                            let ns = cur.saturating_sub(30);
                            self.start_playback_at(ns, 86400);
                        }
                    }
                    if ui.button("+30s").clicked() {
                        if let Some(cur) = self.pb_current_sec {
                            let ns = (cur + 30).min(86390);
                            self.start_playback_at(ns, 86400);
                        }
                    }
                    ui.label("Tốc độ:");
                    egui::ComboBox::from_id_source("pb_speed_combo")
                        .width(64.0)
                        .selected_text(format!("{:.1}×", self.pb_speed))
                        .show_ui(ui, |ui| {
                            for sp in [0.5f32, 1.0, 2.0, 4.0] {
                                ui.selectable_value(&mut self.pb_speed, sp, format!("{sp:.1}×"));
                            }
                        });
                    if ui.button("Chụp ảnh").clicked() {
                        if let Some(ref w) = self.pb_worker {
                            w.request_snapshot();
                        }
                    }
                    if ui
                        .button(if is_rec { "Dừng lưu MP4" } else { "Lưu đoạn MP4" })
                        .clicked()
                    {
                        if let Some(ref w) = self.pb_worker {
                            w.toggle_recording();
                        }
                    }
                });

                ui.add_space(4.0);
                let avail = ui.available_rect_before_wrap();
                let tl_h = 56.0;
                let vid_rect = Rect::from_min_size(
                    avail.min,
                    Vec2::new(avail.width(), (avail.height() - tl_h - 6.0).max(120.0)),
                );
                let tl_rect = Rect::from_min_size(
                    Pos2::new(avail.left(), vid_rect.bottom() + 6.0),
                    Vec2::new(avail.width(), tl_h),
                );
                let painter = ui.painter().clone();
                painter.rect_filled(vid_rect, Rounding::ZERO, COL_BG_TILE);
                painter.rect_stroke(vid_rect, Rounding::ZERO, Stroke::new(1.0_f32, COL_BORDER));

                let mut fetched: Option<(Arc<DecodedFrame>, u64)> = None;
                let mut pb_status_txt: Option<(String, Color32)> = None;
                if let Some(ref w) = self.pb_worker {
                    if let Ok(sh) = w.shared.try_lock() {
                        self.pb_current_sec = Some(sh.current_sec);
                        if sh.frame_seq != self.pb_cached_seq {
                            if let Some(ref f) = sh.latest_frame {
                                fetched = Some((Arc::clone(f), sh.frame_seq));
                            }
                        }
                        match &sh.status {
                            PlaybackStatus::Playing | PlaybackStatus::Paused => {}
                            PlaybackStatus::Connecting => {
                                pb_status_txt = Some(("Đang tải luồng xem lại...".to_string(), COL_TEXT_MUTED));
                            }
                            PlaybackStatus::Finished => {
                                pb_status_txt = Some(("Đã hết đoạn ghi hình.".to_string(), COL_CYAN));
                            }
                            PlaybackStatus::Error(e) => {
                                pb_status_txt = Some((format!("Lỗi xem lại: {e}"), COL_RED));
                            }
                            PlaybackStatus::Idle => {}
                        }
                    }
                }
                if let Some((frame, seq)) = fetched {
                    Self::sync_texture_from_frame(
                        ctx,
                        &mut self.pb_texture,
                        &mut self.pb_rgba_scratch,
                        &frame,
                        "pb_video",
                        false,
                    );
                    self.pb_cached_seq = seq;
                }
                if let Some(ref tex) = self.pb_texture {
                    let ts = tex.size_vec2();
                    let sa = (ts.x / ts.y.max(1.0)).max(0.01);
                    let da = (vid_rect.width() / vid_rect.height().max(1.0)).max(0.01);
                    let (dw, dh) = if da > sa {
                        (vid_rect.height() * sa, vid_rect.height())
                    } else {
                        (vid_rect.width(), vid_rect.width() / sa)
                    };
                    painter.image(
                        tex.id(),
                        Rect::from_center_size(vid_rect.center(), Vec2::new(dw, dh)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    let (txt, col) = pb_status_txt.unwrap_or_else(|| {
                        ("Chọn bản ghi hoặc nhấp vào thanh thời gian bên dưới".to_string(), COL_TEXT_MUTED)
                    });
                    painter.text(
                        vid_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        txt,
                        egui::FontId::proportional(13.0),
                        col,
                    );
                }

                // 24h timeline
                painter.rect_filled(tl_rect, Rounding::same(2.0), COL_BG_PANEL);
                painter.rect_stroke(tl_rect, Rounding::same(2.0), Stroke::new(1.0_f32, COL_BORDER));
                let pad = 12.0;
                let bar = Rect::from_min_max(
                    Pos2::new(tl_rect.left() + pad, tl_rect.top() + 20.0),
                    Pos2::new(tl_rect.right() - pad, tl_rect.bottom() - 18.0),
                );
                painter.rect_filled(bar, Rounding::ZERO, Color32::from_rgb(30, 41, 59));
                for seg in &self.pb_segments {
                    let sx = bar.left() + (seg.start_sec as f32 / 86400.0) * bar.width();
                    let ex = bar.left() + (seg.end_sec as f32 / 86400.0) * bar.width();
                    painter.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(sx, bar.top() + 1.0),
                            Pos2::new(ex.max(sx + 2.0), bar.bottom() - 1.0),
                        ),
                        Rounding::ZERO,
                        COL_GREEN,
                    );
                }
                for h in (0..=24).step_by(2) {
                    let tx = bar.left() + (h as f32 / 24.0) * bar.width();
                    painter.text(
                        Pos2::new(tx, bar.bottom() + 9.0),
                        egui::Align2::CENTER_CENTER,
                        format!("{h:02}"),
                        egui::FontId::proportional(10.0),
                        COL_TEXT_MUTED,
                    );
                }
                if let Some(cur) = self.pb_current_sec {
                    let cx = bar.left() + (cur as f32 / 86400.0) * bar.width();
                    painter.line_segment(
                        [Pos2::new(cx, bar.top() - 2.0), Pos2::new(cx, bar.bottom() + 2.0)],
                        Stroke::new(2.0_f32, COL_RED),
                    );
                    painter.text(
                        Pos2::new(bar.left(), tl_rect.top() + 10.0),
                        egui::Align2::LEFT_CENTER,
                        format!("Vị trí: {}", format_hms(cur)),
                        egui::FontId::proportional(11.0),
                        COL_CYAN,
                    );
                } else {
                    painter.text(
                        Pos2::new(bar.left(), tl_rect.top() + 10.0),
                        egui::Align2::LEFT_CENTER,
                        "Thanh thời gian 24 giờ — nhấp vào vùng xanh để phát",
                        egui::FontId::proportional(11.0),
                        COL_TEXT_MUTED,
                    );
                }
                let tl_resp = ui.interact(bar, egui::Id::new("pb_timeline_bar"), Sense::click());
                if tl_resp.clicked() && !self.pb_segments.is_empty() {
                    if let Some(pos) = tl_resp.interact_pointer_pos() {
                        let ratio = ((pos.x - bar.left()) / bar.width().max(1.0)).clamp(0.0, 0.9999);
                        let sec = (ratio * 86400.0) as u32;
                        let end_sec = self
                            .pb_segments
                            .iter()
                            .find(|s| sec >= s.start_sec && sec <= s.end_sec)
                            .map(|s| s.end_sec)
                            .or_else(|| self.pb_segments.iter().find(|s| s.start_sec >= sec).map(|s| s.end_sec))
                            .unwrap_or(86400);
                        self.start_playback_at(sec, end_sec);
                    }
                }
            });
    }

    fn render_manager_tab(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK).inner_margin(10.0))
            .show_inside(ui, |ui| {
                ui.label(RichText::new("Thiết bị Đầu ghi (NVR/DVR) & Camera RTSP riêng").strong());
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_source("mgr_devs_scroll")
                    .max_height(210.0)
                    .show(ui, |ui| {
                        let devs = self.config.devices.clone();
                        for dev in devs {
                            let sel = self.selected_dev_id.as_deref() == Some(&dev.id)
                                && self.selected_custom_id.is_none();
                            let st = if self.device_syncing.get(&dev.id).copied().unwrap_or(false) {
                                ("Đang đồng bộ...".to_string(), COL_AMBER)
                            } else if let Some(s) = self.device_states.get(&dev.id) {
                                (format!("Online ({} kênh)", s.channels.len()), COL_GREEN)
                            } else if let Some(err) = self.device_errors.get(&dev.id) {
                                (err.clone(), COL_RED)
                            } else {
                                ("Chờ kết nối".to_string(), COL_TEXT_MUTED)
                            };
                            ui.horizontal(|ui| {
                                let label = format!(
                                    "[{}] {}  —  {}  ({})",
                                    dev.protocol.label_vi(),
                                    dev.name,
                                    dev.web_url,
                                    dev.username
                                );
                                if ui.selectable_label(sel, label).clicked() {
                                    self.selected_dev_id = Some(dev.id.clone());
                                    self.selected_custom_id = None;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(st.0).color(st.1).size(11.5));
                                });
                            });
                        }
                        let customs = self.config.custom_cameras.clone();
                        for cam in customs {
                            let sel = self.selected_custom_id.as_deref() == Some(&cam.id);
                            if ui
                                .selectable_label(
                                    sel,
                                    format!("[RTSP] {}  —  {}", cam.name, cam.rtsp_main_url),
                                )
                                .clicked()
                            {
                                self.selected_custom_id = Some(cam.id.clone());
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("+ Thêm Đầu ghi").clicked() {
                        self.dlg_nvr = Some(NvrDialogState {
                            editing_id: None,
                            name: String::new(),
                            web_url: String::new(),
                            rtsp_port: String::new(),
                            username: "admin".to_string(),
                            password: String::new(),
                            protocol: DeviceProtocol::Auto,
                            remember_password: true,
                            error_msg: String::new(),
                        });
                    }
                    if ui.button("+ Camera RTSP").clicked() {
                        self.dlg_custom = Some(CustomCamDialogState {
                            editing_id: None,
                            name: String::new(),
                            rtsp_main: String::new(),
                            rtsp_sub: String::new(),
                            username: "admin".to_string(),
                            password: String::new(),
                            group: String::new(),
                            remember_password: true,
                            testing: false,
                            test_msg: String::new(),
                            test_is_err: false,
                        });
                    }
                    if ui.button("Sửa").clicked() {
                        if let Some(cid) = self.selected_custom_id.clone() {
                            if let Some(cam) = self.config.custom_cameras.iter().find(|c| c.id == cid) {
                                self.dlg_custom = Some(CustomCamDialogState {
                                    editing_id: Some(cam.id.clone()),
                                    name: cam.name.clone(),
                                    rtsp_main: cam.rtsp_main_url.clone(),
                                    rtsp_sub: cam.rtsp_sub_url.clone(),
                                    username: cam.username.clone(),
                                    password: cam.password.clone(),
                                    group: cam.group.clone(),
                                    remember_password: cam.remember_password,
                                    testing: false,
                                    test_msg: String::new(),
                                    test_is_err: false,
                                });
                            }
                        } else if let Some(did) = self.selected_dev_id.clone() {
                            if let Some(dev) = self.config.devices.iter().find(|d| d.id == did) {
                                self.dlg_nvr = Some(NvrDialogState {
                                    editing_id: Some(dev.id.clone()),
                                    name: dev.name.clone(),
                                    web_url: dev.web_url.clone(),
                                    rtsp_port: dev
                                        .rtsp_port_override
                                        .map(|p| p.to_string())
                                        .unwrap_or_default(),
                                    username: dev.username.clone(),
                                    password: dev.password.clone(),
                                    protocol: dev.protocol,
                                    remember_password: dev.remember_password,
                                    error_msg: String::new(),
                                });
                            }
                        }
                    }
                    if ui.button("Xóa").clicked() {
                        if let Some(cid) = self.selected_custom_id.clone() {
                            if let Some(cam) = self.config.custom_cameras.iter().find(|c| c.id == cid) {
                                self.dlg_confirm = Some(ConfirmDialog {
                                    title: "Xác nhận xóa camera RTSP".to_string(),
                                    body: format!("Bạn có chắc chắn muốn xóa '{}'?", cam.name),
                                    action: ConfirmAction::DeleteCustomCam(cid),
                                });
                            }
                        } else if let Some(did) = self.selected_dev_id.clone() {
                            if let Some(dev) = self.config.devices.iter().find(|d| d.id == did) {
                                self.dlg_confirm = Some(ConfirmDialog {
                                    title: "Xác nhận xóa đầu ghi".to_string(),
                                    body: format!("Bạn có chắc chắn muốn xóa đầu ghi '{}'?", dev.name),
                                    action: ConfirmAction::DeleteNvr(did),
                                });
                            }
                        }
                    }
                    if ui.button("Đồng bộ").clicked() {
                        if let Some(did) = self.selected_dev_id.clone() {
                            if let Some(dev) = self.config.devices.iter().find(|d| d.id == did).cloned()
                            {
                                self.sync_device(dev);
                            }
                        }
                    }
                    if ui.button("+ Gán Camera IP").clicked() {
                        if let Some(did) = self.selected_dev_id.clone() {
                            if let Some(dev) = self.config.devices.iter().find(|d| d.id == did).cloned()
                            {
                                self.dlg_add_ip = Some(AddIpDialogState {
                                    dev,
                                    name: String::new(),
                                    ip: String::new(),
                                    port: "80".to_string(),
                                    manufacturer: "ONVIF".to_string(),
                                    username: "admin".to_string(),
                                    password: String::new(),
                                });
                            }
                        }
                    }
                });

                ui.separator();
                ui.label(RichText::new("Danh sách Kênh trên Đầu ghi đang chọn").strong());
                ui.add_space(4.0);
                let sel_dev = self
                    .selected_dev_id
                    .as_ref()
                    .and_then(|id| self.config.devices.iter().find(|d| &d.id == id))
                    .cloned();
                let chs = self
                    .selected_dev_id
                    .as_ref()
                    .and_then(|id| self.device_states.get(id))
                    .map(|st| st.channels.clone())
                    .unwrap_or_default();

                egui::ScrollArea::vertical()
                    .id_source("mgr_chls_scroll")
                    .show(ui, |ui| {
                        for ch in chs {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("CH{:02}", ch.channel_num))
                                        .color(COL_CYAN)
                                        .monospace(),
                                );
                                ui.label(&ch.name);
                                ui.label(
                                    RichText::new(if ch.online { "Online" } else { "Offline" })
                                        .color(if ch.online { COL_GREEN } else { COL_TEXT_MUTED })
                                        .size(11.5),
                                );
                                ui.label(
                                    RichText::new(&ch.rtsp_main_url)
                                        .color(COL_TEXT_MUTED)
                                        .size(11.0),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if let Some(ref dev) = sel_dev {
                                        if ui.small_button("Copy RTSP").clicked() {
                                            ui.output_mut(|o| {
                                                o.copied_text = ch.rtsp_main_url.clone()
                                            });
                                            self.set_status("Đã sao chép link RTSP.");
                                        }
                                        if ui.small_button("OSD").clicked() {
                                            let d = dev.clone();
                                            let resolved = self.device_protocols.get(&d.id).copied();
                                            let guid = ch.guid.clone();
                                            let tx = self.bg_tx.clone();
                                            thread::spawn(move || {
                                                let result = nvr::get_channel_osd(&d, resolved, &guid);
                                                let _ = tx.send(BgEvent::OsdLoaded {
                                                    dev: d,
                                                    guid,
                                                    result,
                                                });
                                            });
                                        }
                                        if ui.small_button("Xóa IP").clicked() {
                                            self.dlg_confirm = Some(ConfirmDialog {
                                                title: "Xác nhận xóa kênh IP".to_string(),
                                                body: format!(
                                                    "Xóa kênh IP '{}' khỏi đầu ghi '{}'?",
                                                    ch.name, dev.name
                                                ),
                                                action: ConfirmAction::DeleteIpChannel(
                                                    dev.clone(),
                                                    ch.guid.clone(),
                                                    ch.name.clone(),
                                                ),
                                            });
                                        }
                                        if ui.small_button("Xem").clicked() {
                                            let item = UnifiedCameraItem {
                                                key: format!("{}:{}", dev.id, ch.guid),
                                                device_id: dev.id.clone(),
                                                name: ch.name.clone(),
                                                short_name: ch.name.clone(),
                                                sub_label: format!("CH{:02}", ch.channel_num),
                                                rtsp_main_url: ch.rtsp_main_url.clone(),
                                                rtsp_sub_url: ch.rtsp_sub_url.clone(),
                                                sub_is_auto_derived: false,
                                                username: dev.username.clone(),
                                                password: dev.password.clone(),
                                                online: ch.online,
                                                recording: ch.recording_status.clone(),
                                                motion: ch.motion_status.clone(),
                                            };
                                            self.active_tab = ActiveTab::LiveView;
                                            self.assign_camera_to_selected_slot(item);
                                        }
                                    }
                                });
                            });
                        }
                    });
            });
    }

    fn render_system_tab(&self, ui: &mut egui::Ui) {
        let hw = SystemResources::probe();
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK).inner_margin(12.0))
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.label(RichText::new("Thông tin máy trạm Linux").strong().color(COL_CYAN));
                    ui.label(format!(
                        "CPU: {} nhân • RAM trống: {:.1}/{:.1} GB ({}% đã dùng) • Đề xuất tối đa: {} camera ({})",
                        hw.cpu_cores,
                        hw.avail_ram_mb as f64 / 1024.0,
                        hw.total_ram_mb as f64 / 1024.0,
                        hw.memory_load_pct,
                        hw.max_cameras,
                        hw.tier_label_vi
                    ));
                    ui.label(format!("File cấu hình: {}", AppConfig::config_path().display()));
                    ui.separator();

                    for dev in &self.config.devices {
                        ui.label(
                            RichText::new(format!("Đầu ghi: {} ({})", dev.name, dev.host))
                                .strong()
                                .color(COL_CYAN),
                        );
                        if let Some(st) = self.device_states.get(&dev.id) {
                            let info = &st.info;
                            ui.label(format!("Model: {}", info.product_model));
                            ui.label(format!("Firmware: {}", info.firmware_version));
                            ui.label(format!(
                                "Serial: {} | Kênh: {} | RTSP: {}",
                                info.serial_number,
                                st.channels.len(),
                                info.rtsp_port
                            ));
                            ui.add_space(4.0);
                            if st.disks.is_empty() {
                                ui.label(RichText::new("Không có thông tin ổ cứng (HDD).").color(COL_TEXT_MUTED));
                            } else {
                                for d in &st.disks {
                                    ui.label(format!(
                                        "  • Khe {} — {} ({}) | {} | Serial: {}",
                                        d.slot,
                                        d.model,
                                        d.size_human(),
                                        d.status_vi(),
                                        d.serial
                                    ));
                                }
                            }
                        } else {
                            ui.label(
                                RichText::new("Chưa đồng bộ được thông tin thiết bị.")
                                    .color(COL_TEXT_MUTED),
                            );
                        }
                        ui.add_space(8.0);
                    }
                });
            });
    }

    fn render_media_tab(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let snap_dir = resolve_storage_dir(&self.config.snapshots_dir);
        let rec_dir = resolve_storage_dir(&self.config.recordings_dir);
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK).inner_margin(10.0))
            .show_inside(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Mở file").clicked() {
                        if let Some(e) = self.media_selected.and_then(|i| self.media_entries.get(i)) {
                            open_with_xdg(&e.path);
                        }
                    }
                    if ui.button("Thư mục Ảnh").clicked() {
                        let _ = fs::create_dir_all(&snap_dir);
                        open_with_xdg(&snap_dir);
                    }
                    if ui.button("Thư mục Video").clicked() {
                        let _ = fs::create_dir_all(&rec_dir);
                        open_with_xdg(&rec_dir);
                    }
                    if ui.button("Xóa").clicked() {
                        if let Some(e) = self.media_selected.and_then(|i| self.media_entries.get(i)) {
                            self.dlg_confirm = Some(ConfirmDialog {
                                title: "Xác nhận xóa file".to_string(),
                                body: format!("Bạn chắc chắn muốn xóa '{}'?", e.file_name),
                                action: ConfirmAction::DeleteMedia(e.path.clone()),
                            });
                        }
                    }
                    if ui.button("Tải lại").clicked() {
                        self.refresh_media_library();
                    }
                });
                ui.separator();
                ui.columns(2, |cols| {
                    egui::ScrollArea::vertical().show(&mut cols[0], |ui| {
                        let entries_len = self.media_entries.len();
                        for idx in 0..entries_len {
                            let (is_video, name, size_kb, mod_s, path) = {
                                let e = &self.media_entries[idx];
                                (
                                    e.is_video,
                                    e.file_name.clone(),
                                    e.size_bytes / 1024,
                                    e.modified_str.clone(),
                                    e.path.clone(),
                                )
                            };
                            let lbl = format!(
                                "[{}] {} ({} KB) — {}",
                                if is_video { "MP4" } else { "PNG" },
                                name,
                                size_kb,
                                mod_s
                            );
                            let resp = ui.selectable_label(self.media_selected == Some(idx), lbl);
                            if resp.clicked() {
                                self.media_selected = Some(idx);
                                if !is_video {
                                    match load_png_as_bgra(&path) {
                                        Ok(frame) => {
                                            Self::sync_texture_from_frame(
                                                ctx,
                                                &mut self.media_preview_tex,
                                                &mut self.media_preview_rgba,
                                                &frame,
                                                "media_preview",
                                                false,
                                            );
                                        }
                                        Err(e) => self.set_status(&e),
                                    }
                                } else {
                                    self.media_preview_tex = None;
                                }
                            }
                            if resp.double_clicked() {
                                open_with_xdg(&path);
                            }
                        }
                    });
                    if let Some(ref tex) = self.media_preview_tex {
                        let avail = cols[1].available_size();
                        let ts = tex.size_vec2();
                        let s = (avail.x / ts.x.max(1.0)).min(avail.y / ts.y.max(1.0)).min(1.0);
                        cols[1].image(egui::load::SizedTexture::new(tex.id(), ts * s));
                    } else {
                        cols[1].label(
                            RichText::new("Chọn ảnh PNG để xem trước hoặc nhấp đúp MP4 để mở.")
                                .color(COL_TEXT_MUTED),
                        );
                    }
                });
            });
    }

    fn render_dialogs(&mut self, ctx: &egui::Context) {
        // 1. Login prompt queue
        if self.dlg_confirm.is_none() && !self.login_queue.is_empty() {
            let mut submit = false;
            let mut skip = false;
            if let Some(ref mut lp) = self.login_queue.first_mut() {
                egui::Window::new(format!("Đăng nhập đầu ghi: {}", lp.dev_name))
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!("Địa chỉ: {}", lp.host));
                        ui.horizontal(|ui| {
                            ui.label("Tài khoản:");
                            ui.text_edit_singleline(&mut lp.username);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Mật khẩu:");
                            ui.add(egui::TextEdit::singleline(&mut lp.password).password(true));
                        });
                        ui.checkbox(&mut lp.remember_password, "Ghi nhớ mật khẩu (mã hóa enc1:)");
                        ui.horizontal(|ui| {
                            if ui.button("Đăng nhập").clicked() {
                                submit = true;
                            }
                            if ui.button("Bỏ qua").clicked() {
                                skip = true;
                            }
                        });
                    });
            }
            if submit || skip {
                let lp = self.login_queue.remove(0);
                if submit {
                    if let Some(dev) = self.config.devices.iter_mut().find(|d| d.id == lp.dev_id) {
                        dev.username = lp.username;
                        dev.password = lp.password;
                        dev.remember_password = lp.remember_password;
                        let cloned = dev.clone();
                        if lp.remember_password {
                            let _ = self.config.save();
                        }
                        self.sync_device(cloned);
                    }
                }
                if self.login_queue.is_empty() {
                    self.initial_login_prompts_done = true;
                    if self.restore_in_progress {
                        self.try_apply_pending_restore();
                    }
                }
            }
        }

        // 2. Add/Edit NVR dialog
        if let Some(mut dlg) = self.dlg_nvr.take() {
            let mut keep = true;
            let mut save = false;
            egui::Window::new(if dlg.editing_id.is_some() {
                "Sửa Đầu ghi (NVR/DVR)"
            } else {
                "Thêm Đầu ghi (NVR/DVR)"
            })
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Tên thiết bị:");
                    ui.text_edit_singleline(&mut dlg.name);
                });
                ui.horizontal(|ui| {
                    ui.label("Link Web / IP:");
                    ui.text_edit_singleline(&mut dlg.web_url);
                });
                ui.horizontal(|ui| {
                    ui.label("Cổng RTSP (tùy chọn):");
                    ui.text_edit_singleline(&mut dlg.rtsp_port);
                });
                ui.horizontal(|ui| {
                    ui.label("Giao thức:");
                    egui::ComboBox::from_id_source("dlg_nvr_proto")
                        .selected_text(dlg.protocol.label_vi())
                        .show_ui(ui, |ui| {
                            for p in [
                                DeviceProtocol::Auto,
                                DeviceProtocol::HikvisionIsapi,
                                DeviceProtocol::DahuaCgi,
                                DeviceProtocol::TvtNvms9000,
                                DeviceProtocol::Onvif,
                            ] {
                                ui.selectable_value(&mut dlg.protocol, p, p.label_vi());
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Tài khoản:");
                    ui.text_edit_singleline(&mut dlg.username);
                });
                ui.horizontal(|ui| {
                    ui.label("Mật khẩu:");
                    ui.add(egui::TextEdit::singleline(&mut dlg.password).password(true));
                });
                ui.checkbox(&mut dlg.remember_password, "Ghi nhớ mật khẩu (mã hóa enc1:)");
                if !dlg.error_msg.is_empty() {
                    ui.label(RichText::new(&dlg.error_msg).color(COL_RED));
                }
                ui.horizontal(|ui| {
                    if ui.button("Lưu").clicked() {
                        save = true;
                    }
                    if ui.button("Hủy").clicked() {
                        keep = false;
                    }
                });
            });
            if save {
                let (host, http_port) = parse_web_url(&dlg.web_url);
                if host.is_empty() {
                    dlg.error_msg = "Địa chỉ IP / URL không hợp lệ!".to_string();
                } else {
                    let dev_id = dlg
                        .editing_id
                        .clone()
                        .unwrap_or_else(|| format!("nvr-{}", chrono::Utc::now().timestamp_millis()));
                    let dev = NvrDeviceConfig {
                        id: dev_id.clone(),
                        name: if dlg.name.trim().is_empty() {
                            format!("Đầu ghi ({host})")
                        } else {
                            dlg.name.trim().to_string()
                        },
                        web_url: dlg.web_url.trim().to_string(),
                        host,
                        http_port,
                        rtsp_port_override: dlg.rtsp_port.trim().parse::<u16>().ok(),
                        username: dlg.username.trim().to_string(),
                        password: dlg.password.clone(),
                        enabled: true,
                        protocol: if dlg.protocol == DeviceProtocol::Auto {
                            detect_protocol_hint(&dlg.web_url)
                        } else {
                            dlg.protocol
                        },
                        remember_password: dlg.remember_password,
                        max_rtsp_streams: None,
                    };
                    if let Some(pos) = self.config.devices.iter().position(|d| d.id == dev_id) {
                        self.config.devices[pos] = dev.clone();
                    } else {
                        self.config.devices.push(dev.clone());
                    }
                    let _ = self.config.save();
                    self.selected_dev_id = Some(dev_id);
                    if self.pb_dev_id.is_none() {
                        self.pb_dev_id = Some(dev.id.clone());
                    }
                    self.sync_device(dev);
                    keep = false;
                }
            }
            if keep {
                self.dlg_nvr = Some(dlg);
            }
        }

        // 3. Add/Edit Custom RTSP dialog
        if let Some(mut dlg) = self.dlg_custom.take() {
            let mut keep = true;
            let mut save = false;
            let mut do_test = false;
            egui::Window::new(if dlg.editing_id.is_some() {
                "Sửa Camera RTSP"
            } else {
                "Thêm Camera RTSP"
            })
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Tên camera:");
                    ui.text_edit_singleline(&mut dlg.name);
                });
                ui.horizontal(|ui| {
                    ui.label("RTSP chính (Main):");
                    ui.text_edit_singleline(&mut dlg.rtsp_main);
                });
                ui.horizontal(|ui| {
                    ui.label("RTSP phụ (tùy chọn):");
                    ui.text_edit_singleline(&mut dlg.rtsp_sub);
                });
                ui.horizontal(|ui| {
                    ui.label("Tài khoản:");
                    ui.text_edit_singleline(&mut dlg.username);
                });
                ui.horizontal(|ui| {
                    ui.label("Mật khẩu:");
                    ui.add(egui::TextEdit::singleline(&mut dlg.password).password(true));
                });
                ui.horizontal(|ui| {
                    ui.label("Nhóm:");
                    ui.text_edit_singleline(&mut dlg.group);
                });
                ui.checkbox(&mut dlg.remember_password, "Ghi nhớ mật khẩu (mã hóa enc1:)");
                if !dlg.test_msg.is_empty() {
                    ui.label(
                        RichText::new(&dlg.test_msg)
                            .color(if dlg.test_is_err { COL_RED } else { COL_GREEN }),
                    );
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!dlg.testing, egui::Button::new("Kiểm tra RTSP"))
                        .clicked()
                    {
                        do_test = true;
                    }
                    if ui.button("Lưu").clicked() {
                        save = true;
                    }
                    if ui.button("Hủy").clicked() {
                        keep = false;
                    }
                });
            });
            if do_test {
                dlg.testing = true;
                dlg.test_msg = "Đang kiểm tra kết nối RTSP...".to_string();
                dlg.test_is_err = false;
                let url = dlg.rtsp_main.trim().to_string();
                let u = if dlg.username.trim().is_empty() {
                    None
                } else {
                    Some(dlg.username.trim().to_string())
                };
                let p = if dlg.password.is_empty() {
                    None
                } else {
                    Some(dlg.password.clone())
                };
                let tx = self.bg_tx.clone();
                thread::spawn(move || {
                    let cfg = camera_app::rtsp::RtspConfig {
                        url,
                        username: u,
                        password: p,
                        scale: None,
                    };
                    let result = match camera_app::rtsp::RtspClient::connect(&cfg) {
                        Ok(mut c) => {
                            let codec = c.codec.label();
                            c.teardown();
                            Ok(format!("Kết nối RTSP thành công ({codec})!"))
                        }
                        Err(e) => Err(format!("Không kết nối được: {e}")),
                    };
                    let _ = tx.send(BgEvent::RtspTested { result });
                });
            }
            if save {
                let cid = dlg
                    .editing_id
                    .clone()
                    .unwrap_or_else(|| format!("cam-{}", chrono::Utc::now().timestamp_millis()));
                let cam = CustomCameraConfig {
                    id: cid.clone(),
                    name: if dlg.name.trim().is_empty() {
                        "Camera RTSP".to_string()
                    } else {
                        dlg.name.trim().to_string()
                    },
                    rtsp_main_url: dlg.rtsp_main.trim().to_string(),
                    rtsp_sub_url: dlg.rtsp_sub.trim().to_string(),
                    username: dlg.username.trim().to_string(),
                    password: dlg.password.clone(),
                    group: dlg.group.trim().to_string(),
                    notes: String::new(),
                    remember_password: dlg.remember_password,
                };
                if let Some(pos) = self.config.custom_cameras.iter().position(|c| c.id == cid) {
                    self.config.custom_cameras[pos] = cam;
                } else {
                    self.config.custom_cameras.push(cam);
                }
                let _ = self.config.save();
                self.set_status("Đã lưu camera RTSP.");
                keep = false;
            }
            if keep {
                self.dlg_custom = Some(dlg);
            }
        }

        // 4. Rename & OSD dialog
        if let Some(mut dlg) = self.dlg_rename_osd.take() {
            let mut keep = true;
            egui::Window::new("Đổi tên & OSD kênh camera")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Tên kênh:");
                        ui.text_edit_singleline(&mut dlg.new_name);
                    });
                    ui.checkbox(&mut dlg.show_name, "Hiện tên camera trên hình");
                    ui.checkbox(&mut dlg.show_time, "Hiện ngày/giờ trên hình");
                    ui.horizontal(|ui| {
                        if ui.button("Lưu lên đầu ghi").clicked() {
                            let mut new_osd = dlg.osd.clone();
                            new_osd.name = dlg.new_name.trim().to_string();
                            new_osd.display_name = dlg.show_name;
                            new_osd.display_time = dlg.show_time;
                            self.dlg_confirm = Some(ConfirmDialog {
                                title: "Xác nhận ghi lên Đầu ghi".to_string(),
                                body: format!(
                                    "Đổi tên '{}' -> '{}' trên đầu ghi '{}'?",
                                    dlg.old_name, new_osd.name, dlg.dev.name
                                ),
                                action: ConfirmAction::RenameOsd {
                                    dev: dlg.dev.clone(),
                                    guid: dlg.guid.clone(),
                                    new_name: new_osd.name.clone(),
                                    osd: new_osd,
                                },
                            });
                            keep = false;
                        }
                        if ui.button("Hủy").clicked() {
                            keep = false;
                        }
                    });
                });
            if keep {
                self.dlg_rename_osd = Some(dlg);
            }
        }

        // 5. Add IP camera dialog
        if let Some(mut dlg) = self.dlg_add_ip.take() {
            let mut keep = true;
            egui::Window::new(format!("Gán Camera IP vào {}", dlg.dev.name))
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Tên:");
                        ui.text_edit_singleline(&mut dlg.name);
                    });
                    ui.horizontal(|ui| {
                        ui.label("IP:");
                        ui.text_edit_singleline(&mut dlg.ip);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Cổng:");
                        ui.text_edit_singleline(&mut dlg.port);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Hãng:");
                        egui::ComboBox::from_id_source("dlg_ip_mfr")
                            .selected_text(&dlg.manufacturer)
                            .show_ui(ui, |ui| {
                                for m in ["ONVIF", "Hikvision", "Dahua", "TVT"] {
                                    ui.selectable_value(&mut dlg.manufacturer, m.to_string(), m);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Tài khoản:");
                        ui.text_edit_singleline(&mut dlg.username);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Mật khẩu:");
                        ui.add(egui::TextEdit::singleline(&mut dlg.password).password(true));
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Thêm").clicked() {
                            let req = AddIpCameraRequest {
                                name: dlg.name.trim().to_string(),
                                ip: dlg.ip.trim().to_string(),
                                port: dlg.port.trim().parse::<u16>().unwrap_or(80),
                                username: dlg.username.trim().to_string(),
                                password: dlg.password.clone(),
                                manufacturer: dlg.manufacturer.clone(),
                            };
                            self.dlg_confirm = Some(ConfirmDialog {
                                title: "Xác nhận gán Camera IP".to_string(),
                                body: format!(
                                    "Gán camera '{}' ({}:{}) trực tiếp vào đầu ghi '{}'?",
                                    req.name, req.ip, req.port, dlg.dev.name
                                ),
                                action: ConfirmAction::AddIp {
                                    dev: dlg.dev.clone(),
                                    req,
                                },
                            });
                            keep = false;
                        }
                        if ui.button("Hủy").clicked() {
                            keep = false;
                        }
                    });
                });
            if keep {
                self.dlg_add_ip = Some(dlg);
            }
        }

        // 6. About/Help dialog
        if self.show_about {
            let mut open = self.show_about;
            egui::Window::new("Thông tin & Hướng dẫn — RustCam VMS")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(RichText::new(format!("RustCam VMS v{}", env!("CARGO_PKG_VERSION"))).strong().color(COL_CYAN));
                    ui.label("Bản Linux native (egui/eframe + FFmpeg libavcodec H.264/H.265).");
                    ui.separator();
                    ui.label(format!("Cấu hình: {}", AppConfig::config_path().display()));
                    ui.label(format!("Ảnh chụp: {}", resolve_storage_dir(&self.config.snapshots_dir).display()));
                    ui.label(format!("Video ghi: {}", resolve_storage_dir(&self.config.recordings_dir).display()));
                    ui.separator();
                    ui.label("Phím tắt: F1 (Thông tin) • F5 (Đồng bộ) • F11 (Toàn màn hình) • ESC (Thoát toàn màn hình)");
                });
            self.show_about = open;
        }

        // 7. Confirmation modal
        if let Some(conf) = self.dlg_confirm.take() {
            let mut confirmed = false;
            let mut cancelled = false;
            egui::Window::new(&conf.title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(&conf.body);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Xác nhận").clicked() {
                            confirmed = true;
                        }
                        if ui.button("Hủy").clicked() {
                            cancelled = true;
                        }
                    });
                });
            if confirmed {
                match conf.action {
                    ConfirmAction::DeleteNvr(id) => {
                        for s in &mut self.slots {
                            if s.cam_item.as_ref().map(|c| c.device_id.as_str()) == Some(id.as_str()) {
                                s.clear();
                            }
                        }
                        self.config.devices.retain(|d| d.id != id);
                        self.device_states.remove(&id);
                        self.device_protocols.remove(&id);
                        self.device_errors.remove(&id);
                        if self.selected_dev_id.as_deref() == Some(id.as_str()) {
                            self.selected_dev_id = self.config.devices.first().map(|d| d.id.clone());
                        }
                        let _ = self.config.save();
                        self.set_status("Đã xóa đầu ghi.");
                    }
                    ConfirmAction::DeleteCustomCam(cid) => {
                        let key = format!("custom:{cid}");
                        for s in &mut self.slots {
                            if s.cam_item.as_ref().map(|c| c.key.as_str()) == Some(key.as_str()) {
                                s.clear();
                            }
                        }
                        self.config.custom_cameras.retain(|c| c.id != cid);
                        self.selected_custom_id = None;
                        let _ = self.config.save();
                        self.set_status("Đã xóa camera RTSP.");
                    }
                    ConfirmAction::DeleteIpChannel(dev, guid, name) => {
                        let resolved = self.device_protocols.get(&dev.id).copied();
                        let tx = self.bg_tx.clone();
                        thread::spawn(move || {
                            let ev = match nvr::delete_ip_camera(&dev, resolved, &guid, &name) {
                                Ok(()) => BgEvent::ActionFinished {
                                    message: format!("Đã xóa kênh IP '{name}'."),
                                    is_error: false,
                                    refresh_device_id: Some(dev.id),
                                },
                                Err(e) => BgEvent::ActionFinished {
                                    message: e,
                                    is_error: true,
                                    refresh_device_id: None,
                                },
                            };
                            let _ = tx.send(ev);
                        });
                    }
                    ConfirmAction::DeleteMedia(path) => {
                        let _ = fs::remove_file(path);
                        self.refresh_media_library();
                        self.set_status("Đã xóa file.");
                    }
                    ConfirmAction::StopAllRecording => {
                        self.stop_all_streams();
                    }
                    ConfirmAction::CloseRecordingTile(idx) => {
                        if let Some(s) = self.slots.get_mut(idx) {
                            s.clear();
                        }
                    }
                    ConfirmAction::RenameOsd {
                        dev,
                        guid,
                        new_name,
                        osd,
                    } => {
                        let resolved = self.device_protocols.get(&dev.id).copied();
                        let tx = self.bg_tx.clone();
                        thread::spawn(move || {
                            let ev = match nvr::save_channel_name_and_osd(
                                &dev,
                                resolved,
                                &guid,
                                &osd,
                                &new_name,
                            ) {
                                Ok(()) => BgEvent::ActionFinished {
                                    message: format!("Đã đổi tên kênh thành '{new_name}'"),
                                    is_error: false,
                                    refresh_device_id: Some(dev.id),
                                },
                                Err(e) => BgEvent::ActionFinished {
                                    message: e,
                                    is_error: true,
                                    refresh_device_id: None,
                                },
                            };
                            let _ = tx.send(ev);
                        });
                    }
                    ConfirmAction::AddIp { dev, req } => {
                        let resolved = self.device_protocols.get(&dev.id).copied();
                        let tx = self.bg_tx.clone();
                        thread::spawn(move || {
                            let ev = match nvr::add_ip_camera(&dev, resolved, &req) {
                                Ok(()) => BgEvent::ActionFinished {
                                    message: "Đã thêm Camera IP vào đầu ghi!".to_string(),
                                    is_error: false,
                                    refresh_device_id: Some(dev.id),
                                },
                                Err(e) => BgEvent::ActionFinished {
                                    message: e,
                                    is_error: true,
                                    refresh_device_id: None,
                                },
                            };
                            let _ = tx.send(ev);
                        });
                    }
                    ConfirmAction::ExitApp => {
                        self.allow_close = true;
                        self.save_view_session(ctx);
                        self.shutdown_all_sessions();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            } else if !cancelled {
                self.dlg_confirm = Some(conf);
            }
        }
    }
}

impl eframe::App for LinuxApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Handle close confirmation if recording
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_close && self.recording_count() > 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.dlg_confirm = Some(ConfirmDialog {
                    title: "Xác nhận thoát ứng dụng".to_string(),
                    body: format!(
                        "Hiện đang ghi hình MP4 trên {} luồng. Bạn chắc chắn muốn thoát?",
                        self.recording_count()
                    ),
                    action: ConfirmAction::ExitApp,
                });
            } else if !self.session_saved {
                self.save_view_session(ctx);
                self.shutdown_all_sessions();
            }
        }

        // Global shortcuts
        if ctx.input(|i| i.key_pressed(Key::F1)) {
            self.show_about = true;
        }
        if ctx.input(|i| i.key_pressed(Key::F5)) {
            self.sync_all_devices();
            self.set_status("Đang đồng bộ lại đầu ghi (F5)...");
        }
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            self.toggle_fullscreen(ctx);
        }
        if self.is_fullscreen && ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.toggle_fullscreen(ctx);
        }

        // Background events & timers
        self.process_bg_events();
        if self.last_poll_at.elapsed() >= Duration::from_secs(35) {
            self.last_poll_at = Instant::now();
            self.poll_statuses();
        }
        if self.last_retry_check.elapsed() >= Duration::from_secs(3) {
            self.last_retry_check = Instant::now();
            let now = Instant::now();
            let retry_devs: Vec<NvrDeviceConfig> = self
                .config
                .devices
                .iter()
                .filter(|d| {
                    d.enabled
                        && !d.password.is_empty()
                        && !self.device_states.contains_key(&d.id)
                        && !self.device_syncing.get(&d.id).copied().unwrap_or(false)
                        && self
                            .device_sync_retry_at
                            .get(&d.id)
                            .map(|&t| now >= t)
                            .unwrap_or(false)
                })
                .cloned()
                .collect();
            for dev in retry_devs {
                self.sync_device(dev);
            }
        }

        // Expire status countdown after 20s
        if let Some((_, started)) = &self.status_msg {
            if started.elapsed().as_secs() >= STATUS_TIMEOUT_SECS {
                self.status_msg = None;
            }
        }

        if !self.is_fullscreen {
            egui::TopBottomPanel::top("top_bar")
                .exact_height(38.0)
                .frame(egui::Frame::none().fill(COL_BG_PANEL).inner_margin(6.0))
                .show(ctx, |ui| {
                    self.render_top_bar(ui, ctx);
                });

            egui::TopBottomPanel::bottom("status_bar")
                .exact_height(24.0)
                .frame(egui::Frame::none().fill(COL_BG_PANEL).inner_margin(4.0))
                .show(ctx, |ui| {
                    if let Some((ref msg, started)) = self.status_msg {
                        let remain = STATUS_TIMEOUT_SECS.saturating_sub(started.elapsed().as_secs());
                        ui.label(
                            RichText::new(format!("{msg} ({remain}s)"))
                                .color(COL_TEXT_LIGHT)
                                .size(11.5),
                        );
                    }
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(COL_BG_DARK))
            .show(ctx, |ui| match self.active_tab {
                ActiveTab::LiveView => self.render_live_tab(ctx, ui),
                ActiveTab::Playback => self.render_playback_tab(ctx, ui),
                ActiveTab::CameraManager => self.render_manager_tab(ui),
                ActiveTab::SystemInfo => self.render_system_tab(ui),
                ActiveTab::MediaLibrary => self.render_media_tab(ctx, ui),
            });

        self.render_dialogs(ctx);

        // Refresh smoothly while any live or playback worker is active (low CPU when idle)
        let active_workers = self.slots.iter().any(|s| s.worker.is_some())
            || self.pb_worker.is_some()
            || !self.device_syncing.is_empty();
        if active_workers || self.status_msg.is_some() {
            let interval_ms = if self.low_cpu.load(Ordering::Relaxed) {
                100
            } else {
                33
            };
            ctx.request_repaint_after(Duration::from_millis(interval_ms));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if !self.shut_down {
            self.shutdown_all_sessions();
        }
    }
}

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 760.0])
            .with_min_inner_size([820.0, 540.0])
            .with_title(format!(
                "RustCam VMS v{} — Xem & Quản Lí Camera",
                env!("CARGO_PKG_VERSION")
            )),
        ..Default::default()
    };
    eframe::run_native(
        "RustCam VMS",
        options,
        Box::new(|cc| Box::new(LinuxApp::new(cc))),
    )
    .map_err(|e| format!("Không khởi tạo được giao diện Linux (eframe): {e}"))
}
