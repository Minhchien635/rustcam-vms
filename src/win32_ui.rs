use camera_app::config::{
    camera_key_device_id, detect_protocol_hint, parse_web_url, recommend_grid_for_area_and_hw,
    tile_size_for_grid, AppConfig, CustomCameraConfig, DeviceProtocol, NvrDeviceConfig,
    SystemResources, ViewSessionConfig, HARD_MIN_TILE_H, HARD_MIN_TILE_W, MAX_GRID_DIM,
    MAX_GRID_SLOTS, RECOMMENDED_MIN_TILE_H, RECOMMENDED_MIN_TILE_W,
};
use camera_app::decoder::DecodedFrame;
use camera_app::nvr::{self, PlaybackSearchResult, RecordingSegment};
use camera_app::nvms::{
    AddIpCameraRequest, CameraChannel, ChannelOsdConfig, ChannelType, MotionStatus,
    NvrFullState, RecordingStatus,
};
use camera_app::playback_worker::{PlaybackStatus, PlaybackWorkerHandle};
use camera_app::recorder::load_png_as_bgra;
use camera_app::stream_worker::{FrameNotifyFn, StreamStatus, StreamWorkerHandle};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    GetDC, GetDeviceCaps, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ReleaseDC,
    SelectObject, SetBkColor, SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CLIP_DEFAULT_PRECIS, COLORONCOLOR, DEFAULT_CHARSET, DEFAULT_QUALITY, DIB_RGB_COLORS,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    FF_DONTCARE, FW_BOLD, FW_NORMAL, HALFTONE, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, LOGPIXELSX,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_BAR_CLASSES, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX,
    LVCF_FMT, LVCF_TEXT, LVCF_WIDTH, LVCFMT_LEFT, LVCOLUMNW, LVIF_TEXT, LVITEMW,
    LVM_DELETEALLITEMS, LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_INSERTITEMW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMTEXTW, LVNI_SELECTED, LVS_EX_FULLROWSELECT,
    LVS_EX_GRIDLINES, LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NMHDR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, SetFocus, VK_ESCAPE, VK_F1, VK_F11, VK_F5,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic,
    IsZoomed, LoadCursorW, LoadIconW, MessageBoxW, MoveWindow, PostMessageW, PostQuitMessage,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPos,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL,
    CBS_DROPDOWNLIST, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, ES_AUTOHSCROLL,
    ES_MULTILINE, ES_PASSWORD, ES_READONLY, GWL_STYLE, GWL_USERDATA, HWND_TOP, IDC_ARROW, IDYES,
    MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_YESNO,
    MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED,
    SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOW, SET_WINDOW_POS_FLAGS,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NOTIFY, WM_PAINT, WM_RBUTTONUP,
    WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_MAXIMIZE, WS_OVERLAPPEDWINDOW, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

// Custom messages
const WM_APP_BG_EVENT: u32 = WM_APP + 1;
const WM_APP_FRAME_READY: u32 = WM_APP + 2;
const WM_APP_DLG_TEST_RESULT: u32 = WM_APP + 3;
const WM_APP_DLG_OSD_LOADED: u32 = WM_APP + 4;
const WM_APP_PB_FRAME_READY: u32 = WM_APP + 5;
const WM_APP_PROMPT_LOGINS: u32 = WM_APP + 6;

// Timer IDs
const TIMER_POLL_STATUS: usize = 1;
const TIMER_REPAINT_THROTTLE: usize = 2;
const TIMER_IDLE_CHECK: usize = 3;
const SIZE_MINIMIZED_WPARAM: usize = 1;
const STATUS_BAR_TIMEOUT_SECS: u64 = 20;

// Command / Control IDs
const ID_TAB_LIVE: usize = 1001;
const ID_TAB_MGR: usize = 1002;
const ID_TAB_SYS: usize = 1003;
const ID_TAB_MEDIA: usize = 1004;
const ID_BTN_REFRESH: usize = 1005;
const ID_BTN_FULLSCREEN: usize = 1006;
const ID_TAB_PLAYBACK: usize = 1007;
const ID_BTN_ABOUT: usize = 1008;

const ID_LIVE_SEARCH: usize = 1101;
const ID_LIVE_STREAM_COMBO: usize = 1102;
const ID_LIVE_LOW_CPU: usize = 1103;
const ID_LIVE_LAYOUT_1: usize = 1104;
const ID_LIVE_LAYOUT_4: usize = 1105;
const ID_LIVE_LAYOUT_9: usize = 1106;
const ID_LIVE_LAYOUT_16: usize = 1107;
const ID_LIVE_PLAY_GRID: usize = 1108;
const ID_LIVE_STOP_ALL: usize = 1109;
const ID_LIVE_LIST: usize = 1110;
const ID_LIVE_SNAP: usize = 1111;
const ID_LIVE_REC: usize = 1112;
const ID_LIVE_TOGGLE_HD: usize = 1113;
const ID_LIVE_MAXIMIZE: usize = 1114;
const ID_LIVE_CLOSE_TILE: usize = 1115;
const ID_LIVE_DEVICE_COMBO: usize = 1116;
const ID_LIVE_LAYOUT_AUTO: usize = 1117;
const ID_LIVE_AUTO_START: usize = 1118;

const ID_MGR_DEV_LIST: usize = 1201;
const ID_MGR_ADD_NVR: usize = 1202;
const ID_MGR_ADD_CUSTOM: usize = 1203;
const ID_MGR_EDIT_DEV: usize = 1204;
const ID_MGR_DEL_DEV: usize = 1205;
const ID_MGR_SYNC_DEV: usize = 1206;
const ID_MGR_CHL_LIST: usize = 1207;
const ID_MGR_VIEW_CHL: usize = 1208;
const ID_MGR_RENAME_OSD: usize = 1209;
const ID_MGR_COPY_RTSP: usize = 1210;
const ID_MGR_ADD_IP: usize = 1211;
const ID_MGR_DEL_IP: usize = 1212;

const ID_SYS_INFO_EDIT: usize = 1301;
const ID_SYS_DISK_LIST: usize = 1302;

const ID_MEDIA_LIST: usize = 1401;
const ID_MEDIA_OPEN: usize = 1402;
const ID_MEDIA_DIR_SNAP: usize = 1403;
const ID_MEDIA_DIR_REC: usize = 1404;
const ID_MEDIA_DELETE: usize = 1405;
const ID_MEDIA_RELOAD: usize = 1406;

const ID_PB_DEVICE: usize = 1501;
const ID_PB_CHANNEL: usize = 1502;
const ID_PB_DATE: usize = 1503;
const ID_PB_PREV_DAY: usize = 1504;
const ID_PB_NEXT_DAY: usize = 1505;
const ID_PB_SEARCH: usize = 1506;
const ID_PB_SEG_LIST: usize = 1507;
const ID_PB_OPEN_WEB: usize = 1508;
const ID_PB_PLAY_PAUSE: usize = 1509;
const ID_PB_STOP: usize = 1510;
const ID_PB_BACK_30: usize = 1511;
const ID_PB_FWD_30: usize = 1512;
const ID_PB_SPEED: usize = 1513;
const ID_PB_SNAP: usize = 1514;
const ID_PB_REC: usize = 1515;

// Common control notification codes
const NM_CLICK: u32 = 0u32.wrapping_sub(2);
const NM_DBLCLK: u32 = 0u32.wrapping_sub(3);
const EN_CHANGE: u32 = 0x0300;
const CBN_SELCHANGE: u32 = 1;
const BST_CHECKED: usize = 1;
const BST_UNCHECKED: usize = 0;

// Colors (COLORREF is 0x00BBGGRR)
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}
const COL_BG_DARK: COLORREF = rgb(15, 23, 42);
const COL_BG_PANEL: COLORREF = rgb(22, 32, 52);
const COL_BG_TILE: COLORREF = rgb(10, 15, 28);
const COL_TEXT_LIGHT: COLORREF = rgb(226, 232, 240);
const COL_TEXT_MUTED: COLORREF = rgb(148, 163, 184);
const COL_CYAN: COLORREF = rgb(56, 189, 248);
const COL_GREEN: COLORREF = rgb(52, 211, 153);
const COL_RED: COLORREF = rgb(248, 113, 113);
const COL_AMBER: COLORREF = rgb(251, 191, 36);
const COL_BORDER: COLORREF = rgb(51, 65, 85);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn get_hwnd_text(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

fn set_hwnd_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

fn set_hwnd_text_if_changed(hwnd: HWND, text: &str) {
    if get_hwnd_text(hwnd) != text {
        set_hwnd_text(hwnd, text);
    }
}

static SYSTEM_DPI: OnceLock<i32> = OnceLock::new();

fn sys_dpi() -> i32 {
    *SYSTEM_DPI.get_or_init(|| unsafe {
        let hdc = GetDC(HWND(0));
        let dpi = if hdc.0 != 0 {
            let d = GetDeviceCaps(hdc, LOGPIXELSX);
            let _ = ReleaseDC(HWND(0), hdc);
            d
        } else {
            96
        };
        if dpi >= 96 { dpi.min(288) } else { 96 }
    })
}

#[inline]
fn dp(px: i32) -> i32 {
    let dpi = sys_dpi();
    if dpi == 96 {
        px
    } else if px >= 0 {
        (px * dpi + 48) / 96
    } else {
        -(((-px) * dpi + 48) / 96)
    }
}

#[inline]
fn to_logical(phys: i32) -> i32 {
    let dpi = sys_dpi();
    if dpi == 96 {
        phys
    } else {
        (phys * 96 + dpi / 2) / dpi
    }
}

fn resolve_storage_dir(dir_str: &str) -> PathBuf {
    let p = Path::new(dir_str);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        let base = std::env::current_dir()
            .ok()
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.to_path_buf()))
            })
            .unwrap_or_else(|| PathBuf::from("."));
        base.join(p)
    }
}

/// ComCtl32 v5-safe `TTTOOLINFOW` (V2 layout, without `lpReserved`), so tooltips work
/// reliably on Windows 7 SP1 – Windows 11 without a Common-Controls v6 manifest.
#[repr(C)]
struct ToolInfoW {
    cb_size: u32,
    u_flags: u32,
    hwnd: HWND,
    u_id: usize,
    rect: RECT,
    hinst: HINSTANCE,
    lpsz_text: PWSTR,
    lparam: LPARAM,
}

unsafe fn create_tooltip_window(owner: HWND, hinst: HINSTANCE) -> HWND {
    let cls = wide("tooltips_class32");
    let tip = CreateWindowExW(
        WINDOW_EX_STYLE(0x0000_0008), // WS_EX_TOPMOST
        PCWSTR(cls.as_ptr()),
        PCWSTR::null(),
        WINDOW_STYLE(0x8000_0000 | 0x0000_0001 | 0x0000_0002), // WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        owner,
        None,
        hinst,
        None,
    );
    if tip.0 != 0 {
        let _ = SetWindowPos(
            tip,
            HWND(-1), // HWND_TOPMOST
            0,
            0,
            0,
            0,
            SET_WINDOW_POS_FLAGS(0x0002 | 0x0001 | 0x0010), // SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE
        );
        SendMessageW(
            tip,
            0x0418, // TTM_SETMAXTIPWIDTH
            WPARAM(0),
            LPARAM(dp(520) as isize),
        );
        SendMessageW(tip, 0x0403 /* TTM_SETDELAYTIME */, WPARAM(2 /* TTDT_AUTOPOP */), LPARAM(15000));
        SendMessageW(tip, 0x0403 /* TTM_SETDELAYTIME */, WPARAM(3 /* TTDT_INITIAL */), LPARAM(250));
    }
    tip
}

unsafe fn add_button_tooltip(hwnd_tip: HWND, owner: HWND, btn: HWND, text: &str) {
    if hwnd_tip.0 == 0 || btn.0 == 0 {
        return;
    }
    let mut text_w = wide(text);
    let mut ti = ToolInfoW {
        cb_size: std::mem::size_of::<ToolInfoW>() as u32,
        u_flags: 0x0001 | 0x0010, // TTF_IDISHWND | TTF_SUBCLASS
        hwnd: owner,
        u_id: btn.0 as usize,
        rect: RECT::default(),
        hinst: HINSTANCE(0),
        lpsz_text: PWSTR(text_w.as_mut_ptr()),
        lparam: LPARAM(0),
    };
    let res = SendMessageW(
        hwnd_tip,
        0x0432, // TTM_ADDTOOLW
        WPARAM(0),
        LPARAM(&mut ti as *mut ToolInfoW as isize),
    );
    if res.0 == 0 {
        // Fallback to V1 struct size (without lparam) for older ComCtl32 builds.
        ti.cb_size = (std::mem::size_of::<ToolInfoW>() - std::mem::size_of::<LPARAM>()) as u32;
        SendMessageW(
            hwnd_tip,
            0x0432, // TTM_ADDTOOLW
            WPARAM(0),
            LPARAM(&mut ti as *mut ToolInfoW as isize),
        );
    }
}

fn set_ctrl_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(hwnd, 0x0030 /* WM_SETFONT */, WPARAM(font.0 as usize), LPARAM(1));
    }
}

#[cfg(target_pointer_width = "64")]
fn get_user_data(hwnd: HWND) -> isize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWL_USERDATA) }
}
#[cfg(target_pointer_width = "32")]
fn get_user_data(hwnd: HWND) -> isize {
    unsafe { GetWindowLongW(hwnd, GWL_USERDATA) as isize }
}

#[cfg(target_pointer_width = "64")]
fn set_user_data(hwnd: HWND, val: isize) {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, GWL_USERDATA, val);
    }
}
#[cfg(target_pointer_width = "32")]
fn set_user_data(hwnd: HWND, val: isize) {
    unsafe {
        SetWindowLongW(hwnd, GWL_USERDATA, val as i32);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    LiveView,
    Playback,
    CameraManager,
    SystemInfo,
    MediaLibrary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridLayout {
    OneByOne,
    TwoByTwo,
    ThreeByThree,
    FourByFour,
    Custom { rows: usize, cols: usize },
}

impl GridLayout {
    fn dims(self) -> (usize, usize) {
        match self {
            Self::OneByOne => (1, 1),
            Self::TwoByTwo => (2, 2),
            Self::ThreeByThree => (3, 3),
            Self::FourByFour => (4, 4),
            Self::Custom { rows, cols } => (rows.clamp(1, MAX_GRID_DIM), cols.clamp(1, MAX_GRID_DIM)),
        }
    }
    fn count(self) -> usize {
        let (r, c) = self.dims();
        r * c
    }
    fn from_dims(rows: usize, cols: usize) -> Self {
        match (rows, cols) {
            (1, 1) => Self::OneByOne,
            (2, 2) => Self::TwoByTwo,
            (3, 3) => Self::ThreeByThree,
            (4, 4) => Self::FourByFour,
            _ => Self::Custom {
                rows: rows.clamp(1, MAX_GRID_DIM),
                cols: cols.clamp(1, MAX_GRID_DIM),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamProfile {
    Auto,
    Sub,
    Main,
}

impl StreamProfile {
    fn use_main(self, layout: GridLayout, allow_quad_hd: bool) -> bool {
        match self {
            Self::Auto => {
                matches!(layout, GridLayout::OneByOne)
                    || (allow_quad_hd && layout.count() <= 4)
            }
            Self::Main => true,
            Self::Sub => false,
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

#[derive(Clone)]
struct MediaEntry {
    path: PathBuf,
    name: String,
    size_bytes: u64,
    modified_str: String,
    is_video: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct TilePaintMeta {
    cell_rect: (i32, i32, i32, i32),
    has_worker: bool,
    has_frame: bool,
    frame_seq: u64,
    is_selected: bool,
    is_motion: bool,
    is_rec: bool,
    is_main: bool,
    codec: camera_app::rtsp::VideoCodec,
    fps_tenths: u32,
    kbps: u32,
    fw: u32,
    fh: u32,
    status_text: String,
    toast_msg: Option<String>,
    cam_name: String,
}

struct GridSlot {
    worker: Option<StreamWorkerHandle>,
    cam_item: Option<UnifiedCameraItem>,
    override_main: Option<bool>,
    cached_frame: Option<Arc<DecodedFrame>>,
    cached_seq: u64,
    painted_meta: Option<TilePaintMeta>,
}

impl GridSlot {
    fn empty() -> Self {
        Self {
            worker: None,
            cam_item: None,
            override_main: None,
            cached_frame: None,
            cached_seq: 0,
            painted_meta: None,
        }
    }

    fn clear(&mut self) {
        if let Some(w) = self.worker.take() {
            w.stop_async();
        }
        self.cam_item = None;
        self.override_main = None;
        self.cached_frame = None;
        self.cached_seq = 0;
        self.painted_meta = None;
    }

    fn pause_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            w.stop_async();
        }
        self.cached_frame = None;
        self.cached_seq = 0;
        self.painted_meta = None;
    }

    fn is_recording(&self) -> bool {
        self.worker.as_ref().map(|w| w.is_recording()).unwrap_or(false)
    }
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
}

enum DeviceRowKind {
    Nvr(String),
    Custom(String),
}

struct Controls {
    // Top bar
    lbl_brand: HWND,
    btn_tab_live: HWND,
    btn_tab_pb: HWND,
    btn_tab_mgr: HWND,
    btn_tab_sys: HWND,
    btn_tab_media: HWND,
    lbl_top_status: HWND,
    btn_refresh: HWND,
    btn_fullscreen: HWND,
    btn_about: HWND,
    // Bottom status bar
    lbl_status_bar: HWND,
    // Tab 1: Live view
    lbl_device_filter: HWND,
    cmb_device_filter: HWND,
    lbl_search: HWND,
    edt_search: HWND,
    lbl_stream: HWND,
    cmb_stream: HWND,
    chk_low_cpu: HWND,
    chk_auto_start: HWND,
    btn_layout_1: HWND,
    btn_layout_4: HWND,
    btn_layout_9: HWND,
    btn_layout_16: HWND,
    btn_layout_auto: HWND,
    btn_play_grid: HWND,
    btn_stop_all: HWND,
    lv_cameras: HWND,
    btn_snap: HWND,
    btn_rec: HWND,
    btn_toggle_hd: HWND,
    btn_maximize: HWND,
    btn_close_tile: HWND,
    lbl_tile_hint: HWND,
    grid_canvas: HWND,
    // Tab 2: Camera Manager
    lbl_mgr_devs: HWND,
    lv_devices: HWND,
    btn_add_nvr: HWND,
    btn_add_custom: HWND,
    btn_edit_dev: HWND,
    btn_del_dev: HWND,
    btn_sync_dev: HWND,
    lbl_mgr_chls: HWND,
    lv_channels: HWND,
    btn_view_chl: HWND,
    btn_rename_osd: HWND,
    btn_copy_rtsp: HWND,
    btn_add_ip: HWND,
    btn_del_ip: HWND,
    // Tab 3: System & HDD
    lbl_sys_title: HWND,
    edt_sys_info: HWND,
    lbl_disk_title: HWND,
    lv_disks: HWND,
    // Tab 4: Media Library
    lbl_media_title: HWND,
    lv_media: HWND,
    btn_media_open: HWND,
    btn_media_dir_snap: HWND,
    btn_media_dir_rec: HWND,
    btn_media_del: HWND,
    btn_media_reload: HWND,
    media_preview: HWND,
    // Tab 5: Playback
    lbl_pb_dev: HWND,
    cmb_pb_dev: HWND,
    lbl_pb_chl: HWND,
    cmb_pb_chl: HWND,
    lbl_pb_date: HWND,
    btn_pb_prev: HWND,
    edt_pb_date: HWND,
    btn_pb_next: HWND,
    btn_pb_search: HWND,
    btn_pb_open_web: HWND,
    lbl_pb_segs: HWND,
    lv_pb_segs: HWND,
    btn_pb_play_pause: HWND,
    btn_pb_stop: HWND,
    btn_pb_back30: HWND,
    btn_pb_fwd30: HWND,
    lbl_pb_speed: HWND,
    cmb_pb_speed: HWND,
    btn_pb_snap: HWND,
    btn_pb_rec: HWND,
    pb_canvas: HWND,
    pb_timeline: HWND,
}

struct AppState {
    hwnd_main: HWND,
    font_normal: HFONT,
    font_bold: HFONT,
    font_small: HFONT,
    controls: Controls,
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
    minimized_since: Option<Instant>,
    suspended_by_minimize: bool,
    last_pb_click: Option<(u32, u32, Instant)>,
    active_tab: ActiveTab,
    grid_layout: GridLayout,
    auto_measured_grid: (usize, usize),
    hw_max_cameras: usize,
    prev_layout_before_max: Option<GridLayout>,
    maximized_slot: Option<usize>,
    selected_slot: usize,
    stream_profile: StreamProfile,
    low_cpu: Arc<AtomicBool>,
    slots: Vec<GridSlot>,
    displayed_cameras: Vec<UnifiedCameraItem>,
    device_filter_options: Vec<Option<String>>,
    live_device_filter: Option<String>,
    device_rows: Vec<DeviceRowKind>,
    selected_device_id: Option<String>,
    displayed_channels: Vec<(NvrDeviceConfig, CameraChannel)>,
    media_entries: Vec<MediaEntry>,
    preview_frame: Option<DecodedFrame>,
    // Playback state
    pb_device_ids: Vec<String>,
    pb_channels: Vec<CameraChannel>,
    pb_segments: Vec<RecordingSegment>,
    pb_available_dates: Vec<String>,
    pb_note: Option<String>,
    pb_current_date: String,
    pb_speed: f32,
    pb_worker: Option<PlaybackWorkerHandle>,
    pb_cached_frame: Option<Arc<DecodedFrame>>,
    pb_cached_seq: u64,
    pb_current_sec: Option<u32>,
    pb_repaint_pending: bool,
    pb_searching: bool,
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
    session_saved_on_close: bool,
    sessions_shut_down: bool,
    launched_at: Instant,
    is_fullscreen: bool,
    fullscreen_entered_at: Option<Instant>,
    fs_mouse_active_at: Option<Instant>,
    fs_last_mouse_pt: (i32, i32),
    fs_hover_exit_btn: bool,
    saved_window_style: i32,
    saved_window_rect: RECT,
    repaint_pending: bool,
    status_msg: RefCell<Option<(String, Instant, u64)>>,
    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
}

/// Read-only GDI/theme handles shared lock-free across `WM_CTLCOLOR*` and modal dialogs
/// so synchronous Win32 callbacks never re-enter `APP`'s `RefCell`.
struct ThemeHandles {
    hinst: isize,
    brush_bg: isize,
    brush_panel: isize,
    lbl_brand: isize,
    font_normal: isize,
    font_bold: isize,
}

static THEME: OnceLock<ThemeHandles> = OnceLock::new();

struct CanvasBackbuffer {
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    w: i32,
    h: i32,
    has_valid_image: bool,
}

impl CanvasBackbuffer {
    const fn new() -> Self {
        Self {
            mem_dc: HDC(0),
            mem_bmp: HBITMAP(0),
            old_bmp: HGDIOBJ(0),
            w: 0,
            h: 0,
            has_valid_image: false,
        }
    }

    unsafe fn release(&mut self) {
        if self.mem_dc.0 != 0 {
            if self.old_bmp.0 != 0 {
                SelectObject(self.mem_dc, self.old_bmp);
                self.old_bmp = HGDIOBJ(0);
            }
            if self.mem_bmp.0 != 0 {
                let _ = DeleteObject(self.mem_bmp);
                self.mem_bmp = HBITMAP(0);
            }
            let _ = DeleteDC(self.mem_dc);
            self.mem_dc = HDC(0);
        }
        self.w = 0;
        self.h = 0;
        self.has_valid_image = false;
    }

    /// Returns `(mem_dc, valid, recreated)`. Recreates the DDB only when `(w, h)` changes.
    unsafe fn ensure(&mut self, hdc: HDC, w: i32, h: i32) -> (HDC, bool, bool) {
        if self.mem_dc.0 != 0 && self.mem_bmp.0 != 0 && self.w == w && self.h == h {
            return (self.mem_dc, true, false);
        }
        self.release();
        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.0 == 0 {
            return (HDC(0), false, true);
        }
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        if mem_bmp.0 == 0 {
            let _ = DeleteDC(mem_dc);
            return (HDC(0), false, true);
        }
        let old_bmp = SelectObject(mem_dc, mem_bmp);
        SetBkMode(mem_dc, TRANSPARENT);
        self.mem_dc = mem_dc;
        self.mem_bmp = mem_bmp;
        self.old_bmp = old_bmp;
        self.w = w;
        self.h = h;
        self.has_valid_image = false;
        (mem_dc, true, true)
    }
}

struct PaintBrushes {
    initialized: bool,
    grid_bg: HBRUSH,
    tile_bg: HBRUSH,
    panel_bg: HBRUSH,
    hud_bg: HBRUSH,
    border: HBRUSH,
    sel_cyan: HBRUSH,
    motion_amber: HBRUSH,
    tl_track: HBRUSH,
    tl_seg: HBRUSH,
    tl_tick: HBRUSH,
    cursor_red: HBRUSH,
}

impl PaintBrushes {
    const fn new() -> Self {
        Self {
            initialized: false,
            grid_bg: HBRUSH(0),
            tile_bg: HBRUSH(0),
            panel_bg: HBRUSH(0),
            hud_bg: HBRUSH(0),
            border: HBRUSH(0),
            sel_cyan: HBRUSH(0),
            motion_amber: HBRUSH(0),
            tl_track: HBRUSH(0),
            tl_seg: HBRUSH(0),
            tl_tick: HBRUSH(0),
            cursor_red: HBRUSH(0),
        }
    }

    unsafe fn ensure(&mut self) {
        if self.initialized {
            return;
        }
        self.grid_bg = CreateSolidBrush(rgb(2, 6, 23));
        self.tile_bg = CreateSolidBrush(COL_BG_TILE);
        self.panel_bg = CreateSolidBrush(COL_BG_PANEL);
        self.hud_bg = CreateSolidBrush(rgb(15, 23, 42));
        self.border = CreateSolidBrush(COL_BORDER);
        self.sel_cyan = CreateSolidBrush(COL_CYAN);
        self.motion_amber = CreateSolidBrush(COL_AMBER);
        self.tl_track = CreateSolidBrush(rgb(30, 41, 59));
        self.tl_seg = CreateSolidBrush(rgb(16, 185, 129));
        self.tl_tick = CreateSolidBrush(rgb(100, 116, 139));
        self.cursor_red = CreateSolidBrush(COL_RED);
        self.initialized = true;
    }

    unsafe fn release(&mut self) {
        if !self.initialized {
            return;
        }
        for br in [
            &mut self.grid_bg,
            &mut self.tile_bg,
            &mut self.panel_bg,
            &mut self.hud_bg,
            &mut self.border,
            &mut self.sel_cyan,
            &mut self.motion_amber,
            &mut self.tl_track,
            &mut self.tl_seg,
            &mut self.tl_tick,
            &mut self.cursor_red,
        ] {
            if br.0 != 0 {
                let _ = DeleteObject(*br);
                *br = HBRUSH(0);
            }
        }
        self.initialized = false;
    }
}

struct GdiPaintCache {
    brushes: PaintBrushes,
    grid_bb: CanvasBackbuffer,
    preview_bb: CanvasBackbuffer,
    pb_video_bb: CanvasBackbuffer,
    pb_timeline_bb: CanvasBackbuffer,
    last_grid_layout_key: (usize, usize, Option<usize>, bool, bool, bool, bool),
}

impl GdiPaintCache {
    const fn new() -> Self {
        Self {
            brushes: PaintBrushes::new(),
            grid_bb: CanvasBackbuffer::new(),
            preview_bb: CanvasBackbuffer::new(),
            pb_video_bb: CanvasBackbuffer::new(),
            pb_timeline_bb: CanvasBackbuffer::new(),
            last_grid_layout_key: (0, 0, None, false, false, false, false),
        }
    }

    unsafe fn release_all(&mut self) {
        self.grid_bb.release();
        self.preview_bb.release();
        self.pb_video_bb.release();
        self.pb_timeline_bb.release();
        self.brushes.release();
    }
}

thread_local! {
    static APP: RefCell<Option<AppState>> = RefCell::new(None);
    static GDI_CACHE: RefCell<GdiPaintCache> = const { RefCell::new(GdiPaintCache::new()) };
}

fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    APP.with(|cell| {
        let mut borrow = cell.try_borrow_mut().ok()?;
        borrow.as_mut().map(f)
    })
}

pub fn run() -> Result<(), String> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW thất bại: {e}"))?
            .into();

        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES | ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let brush_bg = CreateSolidBrush(COL_BG_DARK);
        let brush_panel = CreateSolidBrush(COL_BG_PANEL);

        let cls_main = wide("RustCamMainWnd");
        // Single-instance guard: bring the existing window to the front if already running.
        let existing = FindWindowW(PCWSTR(cls_main.as_ptr()), PCWSTR::null());
        if existing.0 != 0 {
            if IsIconic(existing).as_bool() {
                ShowWindow(existing, SW_RESTORE);
            }
            let _ = SetForegroundWindow(existing);
            return Ok(());
        }
        let app_icon = LoadIconW(hinst, PCWSTR(1usize as *const u16)).unwrap_or_default();
        let wc_main = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: cursor,
            hbrBackground: brush_bg,
            lpszClassName: PCWSTR(cls_main.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_main);

        let cls_grid = wide("RustCamGridWnd");
        let wc_grid = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(grid_wnd_proc),
            hInstance: hinst,
            hCursor: cursor,
            hbrBackground: HBRUSH(0), // Null brush to prevent flicker
            lpszClassName: PCWSTR(cls_grid.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_grid);

        let cls_preview = wide("RustCamPreviewWnd");
        let wc_preview = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(preview_wnd_proc),
            hInstance: hinst,
            hCursor: cursor,
            hbrBackground: HBRUSH(0),
            lpszClassName: PCWSTR(cls_preview.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_preview);

        let cls_dlg = wide("RustCamModalDlg");
        let wc_dlg = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(modal_dlg_proc),
            hInstance: hinst,
            hIcon: app_icon,
            hIconSm: app_icon,
            hCursor: cursor,
            hbrBackground: brush_panel,
            lpszClassName: PCWSTR(cls_dlg.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_dlg);

        let cls_pb = wide("RustCamPbVideoWnd");
        let wc_pb = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(pb_video_wnd_proc),
            hInstance: hinst,
            hCursor: cursor,
            hbrBackground: HBRUSH(0),
            lpszClassName: PCWSTR(cls_pb.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_pb);

        let cls_tl = wide("RustCamTimelineWnd");
        let wc_tl = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(pb_timeline_wnd_proc),
            hInstance: hinst,
            hCursor: cursor,
            hbrBackground: HBRUSH(0),
            lpszClassName: PCWSTR(cls_tl.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc_tl);

        let font_normal = make_font("Segoe UI", -13, FW_NORMAL.0 as i32);
        let font_bold = make_font("Segoe UI", -14, FW_BOLD.0 as i32);
        let font_small = make_font("Segoe UI", -12, FW_NORMAL.0 as i32);

        let title = wide(&format!(
            "RustCam VMS v{} — Xem & Quản Lí Camera",
            env!("CARGO_PKG_VERSION")
        ));
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let win_w = (screen_w - dp(80)).clamp(dp(800).min(screen_w), dp(1280).min(screen_w));
        let win_h = (screen_h - dp(80)).clamp(dp(560).min(screen_h), dp(760).min(screen_h));

        let hwnd_main = CreateWindowExW(
            Default::default(),
            PCWSTR(cls_main.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        );
        if hwnd_main.0 == 0 {
            return Err("Không tạo được cửa sổ chính Win32".to_string());
        }

        let controls = create_all_controls(hwnd_main, hinst, font_normal, font_bold);
        let _ = THEME.set(ThemeHandles {
            hinst: hinst.0,
            brush_bg: brush_bg.0,
            brush_panel: brush_panel.0,
            lbl_brand: controls.lbl_brand.0,
            font_normal: font_normal.0,
            font_bold: font_bold.0,
        });
        let (mut config, cfg_load_warning) = AppConfig::load_with_warning();
        let launched_via_autostart = camera_app::autostart::is_launched_via_autostart();
        if config.auto_start_on_boot {
            let _ = camera_app::autostart::set_autostart_enabled(true);
        } else if camera_app::autostart::is_autostart_registered() {
            config.auto_start_on_boot = true;
            let _ = config.save();
            let _ = camera_app::autostart::set_autostart_enabled(true);
        }
        let saved_session = config.view_session.clone();
        let (
            init_layout,
            init_selected_slot,
            init_stream_profile,
            init_low_cpu,
            init_device_filter,
            init_pending_slots,
            init_pending_max,
            init_restore_active,
            init_auto_started,
            saved_window_maximized,
        ) = if let Some(ref s) = saved_session {
            let layout = GridLayout::from_dims(
                s.grid_rows.clamp(1, MAX_GRID_DIM),
                s.grid_cols.clamp(1, MAX_GRID_DIM),
            );
            let max_cnt = layout.count().min(MAX_GRID_SLOTS);
            let sel = s.selected_slot.min(max_cnt.saturating_sub(1));
            let prof = match s.stream_profile.as_str() {
                "Sub" => StreamProfile::Sub,
                "Main" => StreamProfile::Main,
                _ => StreamProfile::Auto,
            };
            let pending: Vec<Option<String>> = s
                .slot_camera_keys
                .iter()
                .take(max_cnt)
                .cloned()
                .collect();
            let has_pending = pending.iter().any(|k| k.is_some());
            let pend_max = s.maximized_slot.filter(|&m| m < max_cnt);
            let force_boot_autoplay =
                !has_pending && (launched_via_autostart || config.auto_start_on_boot);
            (
                layout,
                sel,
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
                GridLayout::TwoByTwo,
                0,
                StreamProfile::Auto,
                false,
                None,
                Vec::new(),
                None,
                false,
                false,
                false,
            )
        };
        let has_saved_session = saved_session.is_some();
        let initial_saved_slot_keys = init_pending_slots.clone();
        let initial_saved_maximized = init_pending_max;
        let selected_device_id = config.devices.first().map(|d| d.id.clone());
        let (bg_tx, bg_rx) = mpsc::channel();
        let mut slots = Vec::with_capacity(MAX_GRID_SLOTS);
        for _ in 0..MAX_GRID_SLOTS {
            slots.push(GridSlot::empty());
        }

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                hwnd_main,
                font_normal,
                font_bold,
                font_small,
                controls,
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
                minimized_since: None,
                suspended_by_minimize: false,
                last_pb_click: None,
                active_tab: ActiveTab::LiveView,
                grid_layout: init_layout,
                auto_measured_grid: (2, 2),
                hw_max_cameras: 16,
                prev_layout_before_max: None,
                maximized_slot: None,
                selected_slot: init_selected_slot,
                stream_profile: init_stream_profile,
                low_cpu: Arc::new(AtomicBool::new(init_low_cpu)),
                slots,
                displayed_cameras: Vec::new(),
                device_filter_options: Vec::new(),
                live_device_filter: init_device_filter,
                device_rows: Vec::new(),
                selected_device_id,
                displayed_channels: Vec::new(),
                media_entries: Vec::new(),
                preview_frame: None,
                pb_device_ids: Vec::new(),
                pb_channels: Vec::new(),
                pb_segments: Vec::new(),
                pb_available_dates: Vec::new(),
                pb_note: None,
                pb_current_date: chrono::Local::now().format("%Y-%m-%d").to_string(),
                pb_speed: 1.0,
                pb_worker: None,
                pb_cached_frame: None,
                pb_cached_seq: 0,
                pb_current_sec: None,
                pb_repaint_pending: false,
                pb_searching: false,
                auto_started_initial: init_auto_started,
                pending_restore_slots: init_pending_slots,
                initial_saved_slot_keys,
                initial_saved_maximized,
                restore_fallback_slots: Vec::new(),
                pending_restore_maximized: init_pending_max,
                restore_in_progress: init_restore_active,
                restore_kept_count: 0,
                restore_replaced_count: 0,
                initial_login_prompts_done: false,
                session_saved_on_close: false,
                sessions_shut_down: false,
                launched_at: Instant::now(),
                is_fullscreen: false,
                fullscreen_entered_at: None,
                fs_mouse_active_at: None,
                fs_last_mouse_pt: (-1, -1),
                fs_hover_exit_btn: false,
                saved_window_style: 0,
                saved_window_rect: RECT::default(),
                repaint_pending: false,
                status_msg: RefCell::new(None),
                bg_tx,
                bg_rx,
            });
        });

        with_app(|app| {
            let stream_idx = match app.stream_profile {
                StreamProfile::Auto => 0,
                StreamProfile::Sub => 1,
                StreamProfile::Main => 2,
            };
            SendMessageW(
                app.controls.cmb_stream,
                CB_SETCURSEL,
                WPARAM(stream_idx),
                LPARAM(0),
            );
            let low_cpu_on = app.low_cpu.load(Ordering::Relaxed);
            SendMessageW(
                app.controls.chk_low_cpu,
                BM_SETCHECK,
                WPARAM(if low_cpu_on { BST_CHECKED } else { BST_UNCHECKED }),
                LPARAM(0),
            );
            SendMessageW(
                app.controls.chk_auto_start,
                BM_SETCHECK,
                WPARAM(if app.config.auto_start_on_boot {
                    BST_CHECKED
                } else {
                    BST_UNCHECKED
                }),
                LPARAM(0),
            );
            app.refresh_auto_grid_measurement(!has_saved_session);
            app.sync_layout_buttons_ui();
            app.layout_controls();
            let snap_dir = resolve_storage_dir(&app.config.snapshots_dir);
            let rec_dir = resolve_storage_dir(&app.config.recordings_dir);
            let hwnd_tip = create_tooltip_window(hwnd_main, hinst);
            add_button_tooltip(
                hwnd_tip,
                hwnd_main,
                app.controls.chk_auto_start,
                "Tự động mở RustCam VMS khi khởi động Windows và phát ngay các kênh camera.",
            );
            add_button_tooltip(
                hwnd_tip,
                hwnd_main,
                app.controls.btn_snap,
                &format!(
                    "Chụp ảnh khung hình hiện tại (PNG)\r\nVị trí lưu: {}",
                    snap_dir.display()
                ),
            );
            add_button_tooltip(
                hwnd_tip,
                hwnd_main,
                app.controls.btn_rec,
                &format!(
                    "Ghi hình video trực tiếp (MP4)\r\nVị trí lưu: {}",
                    rec_dir.display()
                ),
            );
            add_button_tooltip(
                hwnd_tip,
                hwnd_main,
                app.controls.btn_pb_snap,
                &format!(
                    "Chụp ảnh từ video xem lại (PNG)\r\nVị trí lưu: {}",
                    snap_dir.display()
                ),
            );
            add_button_tooltip(
                hwnd_tip,
                hwnd_main,
                app.controls.btn_pb_rec,
                &format!(
                    "Lưu đoạn video xem lại (MP4)\r\nVị trí lưu: {}",
                    rec_dir.display()
                ),
            );
            app.refresh_device_filter_combo();
            app.refresh_live_camera_list();
            app.update_top_status();
            app.switch_tab(ActiveTab::LiveView);
            app.refresh_devices_table();
            let enabled_nvr_cnt = app.config.devices.iter().filter(|d| d.enabled).count();
            if let Some(ref warn) = cfg_load_warning {
                app.set_status(warn);
            }
            if app.config.devices.is_empty() && app.config.custom_cameras.is_empty() {
                if cfg_load_warning.is_none() {
                    app.set_status("Chưa có đầu ghi nào — vào tab 'Quản lí Camera' → '+ Thêm Đầu ghi' hoặc '+ Camera RTSP' để bắt đầu.");
                }
            } else if enabled_nvr_cnt == 0 && !app.config.custom_cameras.is_empty() {
                if app.restore_in_progress {
                    app.try_apply_pending_restore();
                } else if !app.auto_started_initial {
                    app.auto_started_initial = true;
                    app.play_first_n_cameras(app.grid_layout.count());
                }
            } else if enabled_nvr_cnt == 0 && !app.config.devices.is_empty() {
                if cfg_load_warning.is_none() {
                    app.set_status("Tất cả đầu ghi trong cấu hình đang tạm tắt — vào tab 'Quản lí Camera' để bật lại.");
                }
            } else {
                app.sync_all_devices();
                if app.restore_in_progress {
                    if cfg_load_warning.is_none() {
                        let (r, c) = app.grid_layout.dims();
                        app.set_status(&format!(
                            "Đang khôi phục lưới {c}×{r} và các kênh đã lưu..."
                        ));
                    }
                    app.try_apply_pending_restore();
                } else if cfg_load_warning.is_none() {
                    app.set_status("Đang kết nối đầu ghi camera...");
                }
            }
        });

        SetTimer(hwnd_main, TIMER_POLL_STATUS, 35000, None);
        SetTimer(hwnd_main, TIMER_REPAINT_THROTTLE, 15, None);
        SetTimer(hwnd_main, TIMER_IDLE_CHECK, 3000, None);

        ShowWindow(
            hwnd_main,
            if saved_window_maximized {
                SW_MAXIMIZE
            } else {
                SW_SHOW
            },
        );
        let _ = PostMessageW(hwnd_main, WM_APP_PROMPT_LOGINS, WPARAM(0), LPARAM(0));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == VK_F1.0 as usize {
                    open_about_help_dialog(hwnd_main);
                    continue;
                }
                if msg.wParam.0 == VK_F5.0 as usize {
                    with_app(|app| {
                        app.sync_all_devices();
                        app.set_status("Đang đồng bộ lại đầu ghi (F5)...");
                    });
                    continue;
                }
                if msg.wParam.0 == VK_F11.0 as usize {
                    toggle_fullscreen_outside_borrow(hwnd_main);
                    continue;
                }
                if msg.wParam.0 == VK_ESCAPE.0 as usize {
                    let is_fs = with_app(|app| app.is_fullscreen).unwrap_or(false);
                    if is_fs {
                        toggle_fullscreen_outside_borrow(hwnd_main);
                        continue;
                    }
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        APP.with(|cell| {
            *cell.borrow_mut() = None;
        });

        let _ = DeleteObject(font_normal);
        let _ = DeleteObject(font_bold);
        let _ = DeleteObject(font_small);
        let _ = DeleteObject(brush_bg);
        let _ = DeleteObject(brush_panel);
    }
    Ok(())
}

unsafe fn make_font(face: &str, height: i32, weight: i32) -> HFONT {
    let f = wide(face);
    CreateFontW(
        dp(height),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        DEFAULT_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        PCWSTR(f.as_ptr()),
    )
}

unsafe fn mk_ctrl(
    parent: HWND,
    hinst: HINSTANCE,
    class: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    id: usize,
    font: HFONT,
) -> HWND {
    let c = wide(class);
    let t = wide(text);
    let h = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(ex_style),
        PCWSTR(c.as_ptr()),
        PCWSTR(t.as_ptr()),
        windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
        0,
        0,
        10,
        10,
        parent,
        windows::Win32::UI::WindowsAndMessaging::HMENU(id as isize),
        hinst,
        None,
    );
    set_ctrl_font(h, font);
    h
}

unsafe fn mk_btn(parent: HWND, hinst: HINSTANCE, text: &str, id: usize, font: HFONT) -> HWND {
    mk_ctrl(
        parent,
        hinst,
        "BUTTON",
        text,
        BS_PUSHBUTTON as u32 | WS_TABSTOP.0,
        0,
        id,
        font,
    )
}

unsafe fn mk_lbl(parent: HWND, hinst: HINSTANCE, text: &str, font: HFONT) -> HWND {
    mk_ctrl(parent, hinst, "STATIC", text, 0, 0, 0, font)
}

unsafe fn mk_listview(
    parent: HWND,
    hinst: HINSTANCE,
    id: usize,
    font: HFONT,
    columns: &[(&str, i32)],
) -> HWND {
    let lv = mk_ctrl(
        parent,
        hinst,
        "SysListView32",
        "",
        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER.0,
        WS_EX_CLIENTEDGE.0,
        id,
        font,
    );
    SendMessageW(
        lv,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        WPARAM((LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES) as usize),
        LPARAM((LVS_EX_FULLROWSELECT | LVS_EX_GRIDLINES) as isize),
    );
    for (idx, (title, width)) in columns.iter().enumerate() {
        let mut tw = wide(title);
        let col = LVCOLUMNW {
            mask: LVCF_FMT | LVCF_TEXT | LVCF_WIDTH,
            fmt: LVCFMT_LEFT,
            cx: dp(*width),
            pszText: PWSTR(tw.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            lv,
            LVM_INSERTCOLUMNW,
            WPARAM(idx),
            LPARAM(&col as *const _ as isize),
        );
    }
    lv
}

unsafe fn lv_clear(lv: HWND) {
    SendMessageW(lv, LVM_DELETEALLITEMS, WPARAM(0), LPARAM(0));
}

unsafe fn lv_add_row(lv: HWND, row_idx: i32, values: &[&str]) {
    if values.is_empty() {
        return;
    }
    let mut first = wide(values[0]);
    let item = LVITEMW {
        mask: LVIF_TEXT,
        iItem: row_idx,
        iSubItem: 0,
        pszText: PWSTR(first.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(lv, LVM_INSERTITEMW, WPARAM(0), LPARAM(&item as *const _ as isize));

    for (col_idx, val) in values.iter().enumerate().skip(1) {
        let mut tw = wide(val);
        let sub = LVITEMW {
            iSubItem: col_idx as i32,
            pszText: PWSTR(tw.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            lv,
            LVM_SETITEMTEXTW,
            WPARAM(row_idx as usize),
            LPARAM(&sub as *const _ as isize),
        );
    }
}

unsafe fn lv_selected_index(lv: HWND) -> Option<usize> {
    let idx = SendMessageW(lv, LVM_GETNEXTITEM, WPARAM(usize::MAX), LPARAM(LVNI_SELECTED as isize)).0;
    if idx >= 0 {
        Some(idx as usize)
    } else {
        None
    }
}

unsafe fn create_all_controls(
    hwnd: HWND,
    hinst: HINSTANCE,
    font_normal: HFONT,
    font_bold: HFONT,
) -> Controls {
    let lbl_brand = mk_lbl(hwnd, hinst, "● RustCam VMS", font_bold);
    let btn_tab_live = mk_btn(hwnd, hinst, "Xem trực tiếp", ID_TAB_LIVE, font_bold);
    let btn_tab_pb = mk_btn(hwnd, hinst, "Xem lại", ID_TAB_PLAYBACK, font_normal);
    let btn_tab_mgr = mk_btn(hwnd, hinst, "Quản lí Camera", ID_TAB_MGR, font_normal);
    let btn_tab_sys = mk_btn(hwnd, hinst, "Hệ thống & HDD", ID_TAB_SYS, font_normal);
    let btn_tab_media = mk_btn(hwnd, hinst, "Ảnh & Video", ID_TAB_MEDIA, font_normal);
    let lbl_top_status = mk_lbl(hwnd, hinst, "Đang kết nối...", font_normal);
    let btn_refresh = mk_btn(hwnd, hinst, "Làm mới", ID_BTN_REFRESH, font_normal);
    let btn_fullscreen = mk_btn(hwnd, hinst, "Toàn màn hình (F11)", ID_BTN_FULLSCREEN, font_normal);
    let btn_about = mk_btn(hwnd, hinst, "? Thông tin", ID_BTN_ABOUT, font_normal);
    let lbl_status_bar = mk_lbl(hwnd, hinst, "Sẵn sàng.", font_normal);

    // Tab 1: Live view
    let lbl_device_filter = mk_lbl(hwnd, hinst, "Đầu ghi / Nhóm:", font_normal);
    let cmb_device_filter = mk_ctrl(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        0,
        ID_LIVE_DEVICE_COMBO,
        font_normal,
    );
    let lbl_search = mk_lbl(hwnd, hinst, "Tìm camera:", font_normal);
    let edt_search = mk_ctrl(
        hwnd,
        hinst,
        "EDIT",
        "",
        ES_AUTOHSCROLL as u32 | WS_TABSTOP.0,
        WS_EX_CLIENTEDGE.0,
        ID_LIVE_SEARCH,
        font_normal,
    );
    let lbl_stream = mk_lbl(hwnd, hinst, "Chất lượng luồng:", font_normal);
    let cmb_stream = mk_ctrl(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        0,
        ID_LIVE_STREAM_COMBO,
        font_normal,
    );
    for opt in ["Tự động (Auto - Mặc định)", "Phụ (SD - Nhẹ)", "Chính (Full HD)"] {
        let w = wide(opt);
        SendMessageW(cmb_stream, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
    }
    SendMessageW(cmb_stream, CB_SETCURSEL, WPARAM(0), LPARAM(0));

    let chk_low_cpu = mk_ctrl(
        hwnd,
        hinst,
        "BUTTON",
        "Chế độ tiết kiệm CPU (máy yếu)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        0,
        ID_LIVE_LOW_CPU,
        font_normal,
    );
    let chk_auto_start = mk_ctrl(
        hwnd,
        hinst,
        "BUTTON",
        "Tự bật xem khi mở máy",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        0,
        ID_LIVE_AUTO_START,
        font_normal,
    );
    let btn_layout_1 = mk_btn(hwnd, hinst, "1×1", ID_LIVE_LAYOUT_1, font_normal);
    let btn_layout_4 = mk_btn(hwnd, hinst, "2×2", ID_LIVE_LAYOUT_4, font_bold);
    let btn_layout_9 = mk_btn(hwnd, hinst, "3×3", ID_LIVE_LAYOUT_9, font_normal);
    let btn_layout_16 = mk_btn(hwnd, hinst, "4×4", ID_LIVE_LAYOUT_16, font_normal);
    let btn_layout_auto = mk_btn(hwnd, hinst, "", ID_LIVE_LAYOUT_AUTO, font_normal);
    let btn_play_grid = mk_btn(hwnd, hinst, "Phát tất cả (4)", ID_LIVE_PLAY_GRID, font_normal);
    let btn_stop_all = mk_btn(hwnd, hinst, "Dừng tất cả", ID_LIVE_STOP_ALL, font_normal);

    let lv_cameras = mk_listview(
        hwnd,
        hinst,
        ID_LIVE_LIST,
        font_normal,
        &[("Camera", 132), ("Trạng thái", 92)],
    );

    let btn_snap = mk_btn(hwnd, hinst, "Chụp ảnh", ID_LIVE_SNAP, font_normal);
    let btn_rec = mk_btn(hwnd, hinst, "Ghi hình MP4", ID_LIVE_REC, font_normal);
    let btn_toggle_hd = mk_btn(hwnd, hinst, "Đổi HD / SD", ID_LIVE_TOGGLE_HD, font_normal);
    let btn_maximize = mk_btn(hwnd, hinst, "Phóng to / Thu nhỏ", ID_LIVE_MAXIMIZE, font_normal);
    let btn_close_tile = mk_btn(hwnd, hinst, "Đóng ô", ID_LIVE_CLOSE_TILE, font_normal);
    let lbl_tile_hint = mk_lbl(
        hwnd,
        hinst,
        "Nhấp đúp ô video để phóng to / thu nhỏ",
        font_normal,
    );
    let grid_canvas = mk_ctrl(hwnd, hinst, "RustCamGridWnd", "", 0, 0, 0, font_normal);

    // Tab 2: Camera Manager
    let lbl_mgr_devs = mk_lbl(hwnd, hinst, "Thiết bị Đầu ghi (NVR/DVR) & Camera RTSP riêng", font_bold);
    let lv_devices = mk_listview(
        hwnd,
        hinst,
        ID_MGR_DEV_LIST,
        font_normal,
        &[
            ("Loại", 70),
            ("Tên thiết bị", 220),
            ("Địa chỉ / Web Link", 300),
            ("Tài khoản", 100),
            ("Trạng thái", 240),
        ],
    );
    let btn_add_nvr = mk_btn(hwnd, hinst, "+ Thêm Đầu ghi", ID_MGR_ADD_NVR, font_normal);
    let btn_add_custom = mk_btn(hwnd, hinst, "+ Camera RTSP", ID_MGR_ADD_CUSTOM, font_normal);
    let btn_edit_dev = mk_btn(hwnd, hinst, "Sửa", ID_MGR_EDIT_DEV, font_normal);
    let btn_del_dev = mk_btn(hwnd, hinst, "Xóa", ID_MGR_DEL_DEV, font_normal);
    let btn_sync_dev = mk_btn(hwnd, hinst, "Đồng bộ", ID_MGR_SYNC_DEV, font_normal);

    let lbl_mgr_chls = mk_lbl(hwnd, hinst, "Danh sách Kênh trên Đầu ghi", font_bold);
    let lv_channels = mk_listview(
        hwnd,
        hinst,
        ID_MGR_CHL_LIST,
        font_normal,
        &[
            ("Kênh", 56),
            ("Tên Camera", 150),
            ("Loại", 64),
            ("Trạng thái", 76),
            ("Ghi hình", 86),
            ("Chuyển động", 110),
            ("Luồng phụ", 125),
            ("Link RTSP", 270),
        ],
    );
    let btn_view_chl = mk_btn(hwnd, hinst, "Xem ngay", ID_MGR_VIEW_CHL, font_normal);
    let btn_rename_osd = mk_btn(hwnd, hinst, "Đổi tên & OSD", ID_MGR_RENAME_OSD, font_normal);
    let btn_copy_rtsp = mk_btn(hwnd, hinst, "Copy RTSP", ID_MGR_COPY_RTSP, font_normal);
    let btn_add_ip = mk_btn(hwnd, hinst, "+ Gán Camera IP", ID_MGR_ADD_IP, font_normal);
    let btn_del_ip = mk_btn(hwnd, hinst, "Xóa kênh IP", ID_MGR_DEL_IP, font_normal);

    // Tab 3: System & HDD
    let lbl_sys_title = mk_lbl(hwnd, hinst, "Thông tin Đầu ghi / Hệ thống", font_bold);
    let edt_sys_info = mk_ctrl(
        hwnd,
        hinst,
        "EDIT",
        "",
        (ES_MULTILINE | ES_READONLY) as u32 | WS_VSCROLL.0 | WS_BORDER.0,
        WS_EX_CLIENTEDGE.0,
        ID_SYS_INFO_EDIT,
        font_normal,
    );
    let lbl_disk_title = mk_lbl(hwnd, hinst, "Ổ cứng lưu trữ (HDD)", font_bold);
    let lv_disks = mk_listview(
        hwnd,
        hinst,
        ID_SYS_DISK_LIST,
        font_normal,
        &[
            ("Khe", 60),
            ("Model", 260),
            ("Số Serial", 200),
            ("Dung lượng", 180),
            ("Trạng thái", 160),
        ],
    );

    // Tab 4: Media Library
    let lbl_media_title = mk_lbl(hwnd, hinst, "Thư viện Ảnh chụp (PNG) & Video (MP4)", font_bold);
    let lv_media = mk_listview(
        hwnd,
        hinst,
        ID_MEDIA_LIST,
        font_normal,
        &[
            ("Loại", 55),
            ("Tên file", 260),
            ("Dung lượng", 95),
            ("Thời gian", 150),
        ],
    );
    let btn_media_open = mk_btn(hwnd, hinst, "Mở file", ID_MEDIA_OPEN, font_normal);
    let btn_media_dir_snap = mk_btn(hwnd, hinst, "Thư mục Ảnh", ID_MEDIA_DIR_SNAP, font_normal);
    let btn_media_dir_rec = mk_btn(hwnd, hinst, "Thư mục Video", ID_MEDIA_DIR_REC, font_normal);
    let btn_media_del = mk_btn(hwnd, hinst, "Xóa", ID_MEDIA_DELETE, font_normal);
    let btn_media_reload = mk_btn(hwnd, hinst, "Tải lại", ID_MEDIA_RELOAD, font_normal);
    let media_preview = mk_ctrl(hwnd, hinst, "RustCamPreviewWnd", "", 0, 0, 0, font_normal);

    // Tab 5: Playback
    let today_str = chrono::Local::now().format("%Y-%m-%d").to_string();
    let lbl_pb_dev = mk_lbl(hwnd, hinst, "Đầu ghi:", font_normal);
    let cmb_pb_dev = mk_ctrl(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        0,
        ID_PB_DEVICE,
        font_normal,
    );
    let lbl_pb_chl = mk_lbl(hwnd, hinst, "Kênh camera:", font_normal);
    let cmb_pb_chl = mk_ctrl(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        0,
        ID_PB_CHANNEL,
        font_normal,
    );
    let lbl_pb_date = mk_lbl(hwnd, hinst, "Ngày xem lại (YYYY-MM-DD):", font_normal);
    let btn_pb_prev = mk_btn(hwnd, hinst, "<", ID_PB_PREV_DAY, font_normal);
    let edt_pb_date = mk_ctrl(
        hwnd,
        hinst,
        "EDIT",
        &today_str,
        ES_AUTOHSCROLL as u32 | WS_TABSTOP.0,
        WS_EX_CLIENTEDGE.0,
        ID_PB_DATE,
        font_normal,
    );
    let btn_pb_next = mk_btn(hwnd, hinst, ">", ID_PB_NEXT_DAY, font_normal);
    let btn_pb_search = mk_btn(hwnd, hinst, "Tìm bản ghi", ID_PB_SEARCH, font_bold);
    let btn_pb_open_web = mk_btn(hwnd, hinst, "Mở Web Đầu ghi", ID_PB_OPEN_WEB, font_normal);
    let lbl_pb_segs = mk_lbl(hwnd, hinst, "Danh sách bản ghi (nhấp để phát):", font_normal);
    let lv_pb_segs = mk_listview(
        hwnd,
        hinst,
        ID_PB_SEG_LIST,
        font_normal,
        &[("Bắt đầu", 68), ("Kết thúc", 68), ("Loại", 86)],
    );
    let btn_pb_play_pause = mk_btn(hwnd, hinst, "Phát / Tạm dừng", ID_PB_PLAY_PAUSE, font_normal);
    let btn_pb_stop = mk_btn(hwnd, hinst, "Dừng", ID_PB_STOP, font_normal);
    let btn_pb_back30 = mk_btn(hwnd, hinst, "-30s", ID_PB_BACK_30, font_normal);
    let btn_pb_fwd30 = mk_btn(hwnd, hinst, "+30s", ID_PB_FWD_30, font_normal);
    let lbl_pb_speed = mk_lbl(hwnd, hinst, "Tốc độ:", font_normal);
    let cmb_pb_speed = mk_ctrl(
        hwnd,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        0,
        ID_PB_SPEED,
        font_normal,
    );
    for sp in ["0.5×", "1×", "2×", "4×"] {
        let w = wide(sp);
        SendMessageW(cmb_pb_speed, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
    }
    SendMessageW(cmb_pb_speed, CB_SETCURSEL, WPARAM(1), LPARAM(0));
    let btn_pb_snap = mk_btn(hwnd, hinst, "Chụp ảnh", ID_PB_SNAP, font_normal);
    let btn_pb_rec = mk_btn(hwnd, hinst, "Lưu đoạn MP4", ID_PB_REC, font_normal);
    let pb_canvas = mk_ctrl(hwnd, hinst, "RustCamPbVideoWnd", "", 0, 0, 0, font_normal);
    let pb_timeline = mk_ctrl(hwnd, hinst, "RustCamTimelineWnd", "", 0, 0, 0, font_normal);

    Controls {
        lbl_brand,
        btn_tab_live,
        btn_tab_pb,
        btn_tab_mgr,
        btn_tab_sys,
        btn_tab_media,
        lbl_top_status,
        btn_refresh,
        btn_fullscreen,
        btn_about,
        lbl_status_bar,
        lbl_device_filter,
        cmb_device_filter,
        lbl_search,
        edt_search,
        lbl_stream,
        cmb_stream,
        chk_low_cpu,
        chk_auto_start,
        btn_layout_1,
        btn_layout_4,
        btn_layout_9,
        btn_layout_16,
        btn_layout_auto,
        btn_play_grid,
        btn_stop_all,
        lv_cameras,
        btn_snap,
        btn_rec,
        btn_toggle_hd,
        btn_maximize,
        btn_close_tile,
        lbl_tile_hint,
        grid_canvas,
        lbl_mgr_devs,
        lv_devices,
        btn_add_nvr,
        btn_add_custom,
        btn_edit_dev,
        btn_del_dev,
        btn_sync_dev,
        lbl_mgr_chls,
        lv_channels,
        btn_view_chl,
        btn_rename_osd,
        btn_copy_rtsp,
        btn_add_ip,
        btn_del_ip,
        lbl_sys_title,
        edt_sys_info,
        lbl_disk_title,
        lv_disks,
        lbl_media_title,
        lv_media,
        btn_media_open,
        btn_media_dir_snap,
        btn_media_dir_rec,
        btn_media_del,
        btn_media_reload,
        media_preview,
        lbl_pb_dev,
        cmb_pb_dev,
        lbl_pb_chl,
        cmb_pb_chl,
        lbl_pb_date,
        btn_pb_prev,
        edt_pb_date,
        btn_pb_next,
        btn_pb_search,
        btn_pb_open_web,
        lbl_pb_segs,
        lv_pb_segs,
        btn_pb_play_pause,
        btn_pb_stop,
        btn_pb_back30,
        btn_pb_fwd30,
        lbl_pb_speed,
        cmb_pb_speed,
        btn_pb_snap,
        btn_pb_rec,
        pb_canvas,
        pb_timeline,
    }
}

unsafe fn mv(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    let _ = MoveWindow(hwnd, dp(x), dp(y), dp(w).max(1), dp(h).max(1), true);
}

unsafe fn show(hwnd: HWND, visible: bool) {
    ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
}

impl AppState {
    unsafe fn layout_controls(&self) {
        let mut rc = RECT::default();
        let _ = GetClientRect(self.hwnd_main, &mut rc);
        let phys_cw = rc.right - rc.left;
        let phys_ch = rc.bottom - rc.top;
        let c = &self.controls;

        if self.is_fullscreen {
            let _ = MoveWindow(c.grid_canvas, 0, 0, phys_cw.max(1), phys_ch.max(1), true);
            return;
        }
        let cw = to_logical(phys_cw);
        let ch = to_logical(phys_ch);

        // Top bar (44px)
        mv(c.lbl_brand, 12, 12, 116, 24);
        mv(c.btn_tab_live, 132, 8, 96, 28);
        mv(c.btn_tab_pb, 232, 8, 70, 28);
        mv(c.btn_tab_mgr, 306, 8, 104, 28);
        mv(c.btn_tab_sys, 414, 8, 106, 28);
        mv(c.btn_tab_media, 524, 8, 88, 28);

        let ab_w = 84;
        let fs_w = 134;
        let rf_w = 74;
        mv(c.btn_about, cw - ab_w - 10, 8, ab_w, 28);
        mv(c.btn_fullscreen, cw - ab_w - fs_w - 16, 8, fs_w, 28);
        mv(c.btn_refresh, cw - ab_w - fs_w - rf_w - 22, 8, rf_w, 28);
        let status_x = 618;
        let status_w = (cw - ab_w - fs_w - rf_w - 32 - status_x).max(20);
        mv(c.lbl_top_status, status_x, 14, status_w, 22);

        // Bottom status bar (24px)
        mv(c.lbl_status_bar, 12, ch - 23, cw - 24, 20);

        let top_y = 48;
        let body_h = (ch - top_y - 28).max(200);

        // Tab 1: Live view
        let side_w = 248;
        mv(c.lbl_device_filter, 10, top_y + 2, 140, 18);
        mv(c.cmb_device_filter, 10, top_y + 22, side_w - 12, 160);
        mv(c.lbl_search, 10, top_y + 52, 90, 18);
        mv(c.edt_search, 10, top_y + 72, side_w - 12, 24);
        mv(c.lbl_stream, 10, top_y + 102, 140, 18);
        mv(c.cmb_stream, 10, top_y + 122, side_w - 12, 120);
        mv(c.chk_low_cpu, 10, top_y + 150, side_w - 12, 20);
        mv(c.chk_auto_start, 10, top_y + 172, side_w - 12, 20);

        let row_w = side_w - 12;
        let has_extra_preset = !matches!(self.auto_measured_grid, (1, 1) | (2, 2) | (3, 3) | (4, 4));
        if has_extra_preset {
            let gap = 3;
            let lbw = (row_w - gap * 4) / 5;
            let last_w = row_w - (lbw + gap) * 4;
            mv(c.btn_layout_1, 10, top_y + 198, lbw, 26);
            mv(c.btn_layout_4, 10 + lbw + gap, top_y + 198, lbw, 26);
            mv(c.btn_layout_9, 10 + (lbw + gap) * 2, top_y + 198, lbw, 26);
            mv(c.btn_layout_16, 10 + (lbw + gap) * 3, top_y + 198, lbw, 26);
            mv(c.btn_layout_auto, 10 + (lbw + gap) * 4, top_y + 198, last_w, 26);
            show(
                c.btn_layout_auto,
                self.active_tab == ActiveTab::LiveView && !self.is_fullscreen,
            );
        } else {
            let gap = 4;
            let lbw = (row_w - gap * 3) / 4;
            let last_w = row_w - (lbw + gap) * 3;
            mv(c.btn_layout_1, 10, top_y + 198, lbw, 26);
            mv(c.btn_layout_4, 10 + lbw + gap, top_y + 198, lbw, 26);
            mv(c.btn_layout_9, 10 + (lbw + gap) * 2, top_y + 198, lbw, 26);
            mv(c.btn_layout_16, 10 + (lbw + gap) * 3, top_y + 198, last_w, 26);
            show(c.btn_layout_auto, false);
        }

        let play_w = 134;
        let stop_w = side_w - 12 - play_w - 6;
        mv(c.btn_play_grid, 10, top_y + 230, play_w, 26);
        mv(c.btn_stop_all, 10 + play_w + 6, top_y + 230, stop_w, 26);
        mv(c.lv_cameras, 10, top_y + 262, side_w - 12, (body_h - 264).max(80));

        let vx = side_w + 8;
        let vw = (cw - vx - 10).max(200);
        mv(c.btn_snap, vx, top_y, 82, 28);
        mv(c.btn_rec, vx + 86, top_y, 102, 28);
        mv(c.btn_toggle_hd, vx + 192, top_y, 92, 28);
        mv(c.btn_maximize, vx + 288, top_y, 126, 28);
        mv(c.btn_close_tile, vx + 418, top_y, 70, 28);
        mv(c.lbl_tile_hint, vx + 498, top_y + 6, (vw - 498).max(40), 20);
        mv(c.grid_canvas, vx, top_y + 34, vw, (body_h - 36).max(120));

        // Tab 2: Camera Manager
        let m_x = 12;
        let m_w = (cw - 24).max(400);
        mv(c.lbl_mgr_devs, m_x, top_y + 2, 420, 20);
        let dev_h = ((body_h - 120) / 3).clamp(110, 200);
        mv(c.lv_devices, m_x, top_y + 26, m_w, dev_h);
        let db_y = top_y + 26 + dev_h + 6;
        mv(c.btn_add_nvr, m_x, db_y, 120, 28);
        mv(c.btn_add_custom, m_x + 126, db_y, 120, 28);
        mv(c.btn_edit_dev, m_x + 252, db_y, 70, 28);
        mv(c.btn_del_dev, m_x + 328, db_y, 70, 28);
        mv(c.btn_sync_dev, m_x + 404, db_y, 88, 28);

        let chl_y = db_y + 38;
        mv(c.lbl_mgr_chls, m_x, chl_y, 480, 20);
        let chl_h = (body_h - (chl_y - top_y) - 62).max(120);
        mv(c.lv_channels, m_x, chl_y + 24, m_w, chl_h);
        let cb_y = chl_y + 24 + chl_h + 6;
        mv(c.btn_view_chl, m_x, cb_y, 92, 28);
        mv(c.btn_rename_osd, m_x + 98, cb_y, 118, 28);
        mv(c.btn_copy_rtsp, m_x + 222, cb_y, 96, 28);
        mv(c.btn_add_ip, m_x + 324, cb_y, 126, 28);
        mv(c.btn_del_ip, m_x + 456, cb_y, 100, 28);

        // Tab 3: System & HDD
        mv(c.lbl_sys_title, m_x, top_y + 2, 360, 22);
        let sys_h = ((body_h - 60) / 2).clamp(160, 280);
        mv(c.edt_sys_info, m_x, top_y + 28, m_w, sys_h);
        let dk_y = top_y + 28 + sys_h + 14;
        mv(c.lbl_disk_title, m_x, dk_y, 300, 22);
        mv(c.lv_disks, m_x, dk_y + 26, m_w, (body_h - (dk_y - top_y) - 30).max(100));

        // Tab 4: Media Library
        mv(c.lbl_media_title, m_x, top_y + 2, 420, 22);
        let list_w = ((m_w - 12) * 58 / 100).clamp(320, 620);
        let prev_x = m_x + list_w + 12;
        let prev_w = (cw - prev_x - 12).max(160);
        mv(c.lv_media, m_x, top_y + 28, list_w, (body_h - 66).max(140));
        let mb_y = top_y + 28 + (body_h - 66).max(140) + 6;
        mv(c.btn_media_open, m_x, mb_y, 82, 28);
        mv(c.btn_media_dir_snap, m_x + 88, mb_y, 102, 28);
        mv(c.btn_media_dir_rec, m_x + 196, mb_y, 106, 28);
        mv(c.btn_media_del, m_x + 308, mb_y, 68, 28);
        mv(c.btn_media_reload, m_x + 382, mb_y, 76, 28);
        mv(c.media_preview, prev_x, top_y + 28, prev_w, (body_h - 34).max(140));

        // Tab 5: Playback
        let pb_side_w = 276;
        mv(c.lbl_pb_dev, 10, top_y + 2, 160, 18);
        mv(c.cmb_pb_dev, 10, top_y + 22, pb_side_w - 12, 180);
        mv(c.lbl_pb_chl, 10, top_y + 52, 160, 18);
        mv(c.cmb_pb_chl, 10, top_y + 72, pb_side_w - 12, 240);
        mv(c.lbl_pb_date, 10, top_y + 102, 200, 18);
        mv(c.btn_pb_prev, 10, top_y + 122, 32, 24);
        mv(c.edt_pb_date, 46, top_y + 122, pb_side_w - 12 - 72, 24);
        mv(c.btn_pb_next, 10 + pb_side_w - 12 - 32, top_y + 122, 32, 24);
        mv(c.btn_pb_search, 10, top_y + 152, 130, 28);
        mv(c.btn_pb_open_web, 146, top_y + 152, pb_side_w - 12 - 136, 28);
        mv(c.lbl_pb_segs, 10, top_y + 186, pb_side_w - 12, 18);
        mv(c.lv_pb_segs, 10, top_y + 206, pb_side_w - 12, (body_h - 208).max(100));

        let px = pb_side_w + 8;
        let pw = (cw - px - 10).max(200);
        mv(c.btn_pb_play_pause, px, top_y, 110, 28);
        mv(c.btn_pb_stop, px + 114, top_y, 56, 28);
        mv(c.btn_pb_back30, px + 174, top_y, 50, 28);
        mv(c.btn_pb_fwd30, px + 228, top_y, 50, 28);
        mv(c.lbl_pb_speed, px + 286, top_y + 6, 48, 20);
        mv(c.cmb_pb_speed, px + 336, top_y + 2, 66, 120);
        mv(c.btn_pb_snap, px + 410, top_y, 78, 28);
        mv(c.btn_pb_rec, px + 492, top_y, 112, 28);
        let tl_h = 58;
        let pb_vid_h = (body_h - 34 - tl_h - 6).max(120);
        mv(c.pb_canvas, px, top_y + 34, pw, pb_vid_h);
        mv(c.pb_timeline, px, top_y + 34 + pb_vid_h + 6, pw, tl_h);
    }

    unsafe fn switch_tab(&mut self, tab: ActiveTab) {
        if tab != ActiveTab::Playback && self.pb_worker.is_some() {
            self.stop_playback();
        }
        self.active_tab = tab;
        let c = &self.controls;

        let is_live = tab == ActiveTab::LiveView;
        for h in [
            c.lbl_device_filter, c.cmb_device_filter,
            c.lbl_search, c.edt_search, c.lbl_stream, c.cmb_stream, c.chk_low_cpu,
            c.chk_auto_start,
            c.btn_layout_1, c.btn_layout_4, c.btn_layout_9, c.btn_layout_16,
            c.btn_play_grid, c.btn_stop_all, c.lv_cameras,
            c.btn_snap, c.btn_rec, c.btn_toggle_hd, c.btn_maximize, c.btn_close_tile,
            c.lbl_tile_hint, c.grid_canvas,
        ] {
            show(h, is_live);
        }
        let has_extra_preset = !matches!(self.auto_measured_grid, (1, 1) | (2, 2) | (3, 3) | (4, 4));
        show(c.btn_layout_auto, is_live && has_extra_preset && !self.is_fullscreen);

        let is_mgr = tab == ActiveTab::CameraManager;
        for h in [
            c.lbl_mgr_devs, c.lv_devices, c.btn_add_nvr, c.btn_add_custom,
            c.btn_edit_dev, c.btn_del_dev, c.btn_sync_dev,
            c.lbl_mgr_chls, c.lv_channels, c.btn_view_chl, c.btn_rename_osd,
            c.btn_copy_rtsp, c.btn_add_ip, c.btn_del_ip,
        ] {
            show(h, is_mgr);
        }

        let is_sys = tab == ActiveTab::SystemInfo;
        for h in [c.lbl_sys_title, c.edt_sys_info, c.lbl_disk_title, c.lv_disks] {
            show(h, is_sys);
        }

        let is_media = tab == ActiveTab::MediaLibrary;
        for h in [
            c.lbl_media_title, c.lv_media, c.btn_media_open, c.btn_media_dir_snap,
            c.btn_media_dir_rec, c.btn_media_del, c.btn_media_reload, c.media_preview,
        ] {
            show(h, is_media);
        }

        let is_pb = tab == ActiveTab::Playback;
        for h in [
            c.lbl_pb_dev, c.cmb_pb_dev, c.lbl_pb_chl, c.cmb_pb_chl,
            c.lbl_pb_date, c.btn_pb_prev, c.edt_pb_date, c.btn_pb_next,
            c.btn_pb_search, c.btn_pb_open_web, c.lbl_pb_segs, c.lv_pb_segs,
            c.btn_pb_play_pause, c.btn_pb_stop, c.btn_pb_back30, c.btn_pb_fwd30,
            c.lbl_pb_speed, c.cmb_pb_speed, c.btn_pb_snap, c.btn_pb_rec,
            c.pb_canvas, c.pb_timeline,
        ] {
            show(h, is_pb);
        }

        set_ctrl_font(c.btn_tab_live, if is_live { self.font_bold } else { self.font_normal });
        set_ctrl_font(c.btn_tab_pb, if is_pb { self.font_bold } else { self.font_normal });
        set_ctrl_font(c.btn_tab_mgr, if is_mgr { self.font_bold } else { self.font_normal });
        set_ctrl_font(c.btn_tab_sys, if is_sys { self.font_bold } else { self.font_normal });
        set_ctrl_font(c.btn_tab_media, if is_media { self.font_bold } else { self.font_normal });

        match tab {
            ActiveTab::LiveView => {
                let grid_canvas = c.grid_canvas;
                self.refresh_live_camera_list();
                let _ = InvalidateRect(grid_canvas, None, false);
            }
            ActiveTab::Playback => {
                let pb_canvas = c.pb_canvas;
                let pb_tl = c.pb_timeline;
                self.refresh_playback_combos();
                let _ = InvalidateRect(pb_canvas, None, false);
                let _ = InvalidateRect(pb_tl, None, false);
            }
            ActiveTab::CameraManager => {
                self.refresh_devices_table();
                self.refresh_channels_table();
            }
            ActiveTab::SystemInfo => self.refresh_system_info(),
            ActiveTab::MediaLibrary => self.refresh_media_library(),
        }
    }

    fn set_status(&self, msg: &str) {
        if msg.trim().is_empty() {
            *self.status_msg.borrow_mut() = None;
            set_hwnd_text_if_changed(self.controls.lbl_status_bar, "");
        } else {
            *self.status_msg.borrow_mut() =
                Some((msg.to_string(), Instant::now(), STATUS_BAR_TIMEOUT_SECS));
            set_hwnd_text_if_changed(
                self.controls.lbl_status_bar,
                &format!("{msg} ({STATUS_BAR_TIMEOUT_SECS}s)"),
            );
        }
    }

    fn tick_status_bar_countdown(&self) {
        let mut guard = self.status_msg.borrow_mut();
        let clear = if let Some((ref msg, started, ref mut last_shown)) = *guard {
            let elapsed = started.elapsed().as_secs();
            if elapsed >= STATUS_BAR_TIMEOUT_SECS {
                set_hwnd_text_if_changed(self.controls.lbl_status_bar, "");
                true
            } else {
                let remain = STATUS_BAR_TIMEOUT_SECS - elapsed;
                if remain != *last_shown {
                    *last_shown = remain;
                    set_hwnd_text_if_changed(
                        self.controls.lbl_status_bar,
                        &format!("{msg} ({remain}s)"),
                    );
                }
                false
            }
        } else {
            false
        };
        if clear {
            *guard = None;
        }
    }

    fn make_notify_cb(&self) -> FrameNotifyFn {
        let hwnd_raw = self.hwnd_main.0;
        Arc::new(move || unsafe {
            let _ = PostMessageW(HWND(hwnd_raw), WM_APP_FRAME_READY, WPARAM(0), LPARAM(0));
        })
    }

    fn sync_all_devices(&mut self) {
        let devs = self.config.devices.clone();
        for dev in devs {
            if !dev.enabled {
                continue;
            }
            if dev.password.is_empty() {
                let msg = if dev.remember_password {
                    "Cần nhập mật khẩu (không giải mã được mật khẩu cũ từ máy khác)"
                } else {
                    "Chưa đăng nhập (chưa ghi nhớ mật khẩu)"
                };
                self.device_errors.insert(dev.id.clone(), msg.to_string());
                continue;
            }
            self.sync_device(dev);
        }
        self.update_top_status();
    }

    fn sync_device(&mut self, dev: NvrDeviceConfig) {
        self.device_syncing.insert(dev.id.clone(), true);
        let tx = self.bg_tx.clone();
        let hwnd_raw = self.hwnd_main.0;
        thread::spawn(move || {
            let result = nvr::fetch_full_state(&dev);
            let _ = tx.send(BgEvent::DeviceSynced {
                device_id: dev.id,
                result,
            });
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw), WM_APP_BG_EVENT, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn poll_statuses(&mut self) {
        if self.minimized_since.is_some() {
            return;
        }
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
            let hwnd_raw = self.hwnd_main.0;
            thread::spawn(move || {
                let result = nvr::fetch_status_snapshot(&dev, resolved);
                let _ = tx.send(BgEvent::DeviceStatusPolled {
                    device_id: dev.id,
                    result,
                });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw), WM_APP_BG_EVENT, WPARAM(0), LPARAM(0));
                }
                lock_flag.store(false, Ordering::SeqCst);
            });
        }
    }

    unsafe fn process_bg_events(&mut self) -> Vec<String> {
        let mut error_popups = Vec::new();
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
                            let dev_name = self
                                .config
                                .devices
                                .iter()
                                .find(|d| d.id == device_id)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| device_id.clone());
                            if self.selected_device_id.is_none() {
                                self.selected_device_id = Some(device_id);
                            }
                            self.update_top_status();
                            self.refresh_device_filter_combo();
                            self.refresh_live_camera_list();
                            if self.active_tab == ActiveTab::Playback {
                                self.refresh_playback_combos();
                            } else if self.active_tab == ActiveTab::CameraManager {
                                self.refresh_devices_table();
                                self.refresh_channels_table();
                            } else if self.active_tab == ActiveTab::SystemInfo {
                                self.refresh_system_info();
                            }
                            let total_channels: usize =
                                self.device_states.values().map(|s| s.channels.len()).sum();
                            let synced_devs = self.device_states.len();
                            if synced_devs > 1 {
                                self.set_status(&format!(
                                    "Đã đồng bộ {dev_name} ({count} kênh) — Tổng: {total_channels} kênh ({synced_devs} đầu ghi)."
                                ));
                            } else {
                                self.set_status(&format!("Đã đồng bộ {count} kênh camera."));
                            }
                            if !self.auto_started_initial && !self.restore_in_progress && count > 0 {
                                self.auto_started_initial = true;
                                self.play_first_n_cameras(self.grid_layout.count());
                            } else if self.restore_in_progress {
                                self.try_apply_pending_restore();
                            }
                        }
                        Err(err) => {
                            let dev_name = self
                                .config
                                .devices
                                .iter()
                                .find(|d| d.id == device_id)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| device_id.clone());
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
                            self.device_errors.insert(
                                device_id,
                                format!("Chưa kết nối được (sẽ tự thử lại): {err}"),
                            );
                            self.update_top_status();
                            self.set_status(&format!(
                                "Chưa kết nối được tới '{dev_name}' (mất mạng/thiết bị tắt) — đã lưu cấu hình và sẽ tự thử kết nối lại."
                            ));
                            if self.active_tab == ActiveTab::CameraManager {
                                self.refresh_devices_table();
                            }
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
                        if self.device_errors.remove(&device_id).is_some() {
                            self.update_top_status();
                            if self.active_tab == ActiveTab::CameraManager {
                                self.refresh_devices_table();
                            }
                        }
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
                        if self.active_tab == ActiveTab::LiveView {
                            self.refresh_live_camera_list();
                            let _ = InvalidateRect(self.controls.grid_canvas, None, false);
                        } else if self.active_tab == ActiveTab::CameraManager {
                            self.refresh_channels_table();
                        }
                    }
                    Err(e) => {
                        let fails = self
                            .device_poll_failures
                            .entry(device_id.clone())
                            .and_modify(|c| *c = c.saturating_add(1))
                            .or_insert(1);
                        let fail_cnt = *fails;
                        let wait_s = match fail_cnt {
                            1 => 60u64,
                            2 => 120,
                            _ => 240,
                        };
                        self.device_poll_backoff_until
                            .insert(device_id.clone(), Instant::now() + Duration::from_secs(wait_s));
                        if fail_cnt >= 2 {
                            self.device_errors.insert(
                                device_id,
                                format!("Mất kết nối tạm thời (đang tự thử lại): {e}"),
                            );
                            self.update_top_status();
                        }
                    }
                },
                BgEvent::ActionFinished {
                    message,
                    is_error,
                    refresh_device_id,
                } => {
                    self.set_status(&message);
                    if is_error {
                        error_popups.push(message);
                    }
                    if let Some(dev_id) = refresh_device_id {
                        if let Some(dev) =
                            self.config.devices.iter().find(|d| d.id == dev_id).cloned()
                        {
                            self.sync_device(dev);
                        }
                    }
                }
                BgEvent::PlaybackSearched { result } => {
                    self.pb_searching = false;
                    match result {
                        Ok(res) => {
                            self.pb_current_date = res.date;
                            self.pb_segments = res.segments;
                            self.pb_available_dates = res.available_dates;
                            self.pb_note = res.note;
                            lv_clear(self.controls.lv_pb_segs);
                            for (i, seg) in self.pb_segments.iter().enumerate() {
                                lv_add_row(
                                    self.controls.lv_pb_segs,
                                    i as i32,
                                    &[&seg.start_time_str, &seg.end_time_str, &seg.record_type],
                                );
                            }
                            if let Some(ref note) = self.pb_note {
                                self.set_status(&note.replace('\n', " "));
                            } else {
                                self.set_status(&format!(
                                    "Tìm thấy {} đoạn ghi hình ngày {}.",
                                    self.pb_segments.len(),
                                    self.pb_current_date
                                ));
                            }
                        }
                        Err(e) => {
                            self.pb_segments.clear();
                            self.pb_note = Some(format!("Lỗi tìm bản ghi: {e}"));
                            lv_clear(self.controls.lv_pb_segs);
                            self.set_status(&format!("Lỗi tìm bản ghi: {e}"));
                        }
                    }
                    let _ = InvalidateRect(self.controls.pb_canvas, None, false);
                    let _ = InvalidateRect(self.controls.pb_timeline, None, false);
                }
            }
        }
        error_popups
    }

    fn update_top_status(&self) {
        let enabled_devs: Vec<&NvrDeviceConfig> =
            self.config.devices.iter().filter(|d| d.enabled).collect();
        if enabled_devs.is_empty() {
            set_hwnd_text(self.controls.lbl_top_status, "Chưa cấu hình đầu ghi");
            return;
        }
        let mut synced = 0usize;
        let mut syncing = 0usize;
        let mut total_ch = 0usize;
        let mut online_ch = 0usize;
        let mut total_disks = 0usize;
        let mut all_disks_ok = true;

        for dev in &enabled_devs {
            if let Some(state) = self.device_states.get(&dev.id) {
                synced += 1;
                total_ch += state.channels.len();
                online_ch += state.channels.iter().filter(|c| c.online).count();
                total_disks += state.disks.len();
                if state
                    .disks
                    .iter()
                    .any(|d| !d.status.eq_ignore_ascii_case("read/write"))
                {
                    all_disks_ok = false;
                }
            } else if self.device_syncing.get(&dev.id).copied().unwrap_or(false) {
                syncing += 1;
            }
        }

        if synced > 0 {
            let disk_txt = if total_disks == 0 {
                "Không HDD"
            } else if all_disks_ok {
                "HDD Tốt"
            } else {
                "HDD Lỗi"
            };
            set_hwnd_text(
                self.controls.lbl_top_status,
                &format!(
                    "{}/{} Đầu ghi • {} kênh ({} Online) • {}",
                    synced,
                    enabled_devs.len(),
                    total_ch,
                    online_ch,
                    disk_txt
                ),
            );
        } else if syncing > 0 {
            set_hwnd_text(self.controls.lbl_top_status, "Đang kết nối đầu ghi...");
        } else {
            set_hwnd_text(self.controls.lbl_top_status, "Mất kết nối đầu ghi");
        }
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
                    let sub_label = if multi {
                        format!(
                            "{} CH{:02} {}",
                            dev.host,
                            ch.channel_num,
                            ch.chl_type.label_vi()
                        )
                    } else {
                        format!("CH{:02} {}", ch.channel_num, ch.chl_type.label_vi())
                    };
                    items.push(UnifiedCameraItem {
                        key: format!("{}:{}", dev.id, ch.guid),
                        device_id: dev.id.clone(),
                        name,
                        short_name: ch.name.clone(),
                        sub_label,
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
        for cam in &self.config.custom_cameras {
            let (sub, sub_is_auto_derived) = if cam.rtsp_sub_url.trim().is_empty() {
                match camera_app::rtsp::suggest_sub_stream_url(&cam.rtsp_main_url) {
                    Some(derived) => (derived, true),
                    None => (cam.rtsp_main_url.clone(), false),
                }
            } else {
                (cam.rtsp_sub_url.clone(), false)
            };
            items.push(UnifiedCameraItem {
                key: format!("custom:{}", cam.id),
                device_id: "custom".to_string(),
                name: cam.name.clone(),
                short_name: cam.name.clone(),
                sub_label: if cam.group.is_empty() {
                    "RTSP".to_string()
                } else {
                    cam.group.clone()
                },
                rtsp_main_url: cam.rtsp_main_url.clone(),
                rtsp_sub_url: sub,
                sub_is_auto_derived,
                username: cam.username.clone(),
                password: cam.password.clone(),
                online: true,
                recording: RecordingStatus::Off,
                motion: MotionStatus::NoSupport,
            });
        }
        items
    }

    unsafe fn refresh_device_filter_combo(&mut self) {
        let cmb = self.controls.cmb_device_filter;
        SendMessageW(cmb, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        self.device_filter_options.clear();

        let all_w = wide("Tất cả đầu ghi");
        SendMessageW(cmb, CB_ADDSTRING, WPARAM(0), LPARAM(all_w.as_ptr() as isize));
        self.device_filter_options.push(None);

        for dev in &self.config.devices {
            let label = if let Some(st) = self.device_states.get(&dev.id) {
                format!("{} ({} kênh)", dev.name, st.channels.len())
            } else {
                dev.name.clone()
            };
            let w = wide(&label);
            SendMessageW(cmb, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            self.device_filter_options.push(Some(dev.id.clone()));
        }

        if !self.config.custom_cameras.is_empty() {
            let label = format!("Camera RTSP riêng ({})", self.config.custom_cameras.len());
            let w = wide(&label);
            SendMessageW(cmb, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            self.device_filter_options.push(Some("custom".to_string()));
        }

        let sel_idx = self
            .device_filter_options
            .iter()
            .position(|opt| *opt == self.live_device_filter)
            .unwrap_or_else(|| {
                self.live_device_filter = None;
                0
            });
        SendMessageW(cmb, CB_SETCURSEL, WPARAM(sel_idx), LPARAM(0));
    }

    unsafe fn refresh_live_camera_list(&mut self) {
        let filter = get_hwnd_text(self.controls.edt_search).trim().to_lowercase();
        let dev_filter = self.live_device_filter.as_deref();
        let all = self.unified_cameras();
        self.displayed_cameras = all
            .into_iter()
            .filter(|c| match dev_filter {
                Some(id) => c.device_id == id,
                None => true,
            })
            .filter(|c| {
                filter.is_empty()
                    || c.name.to_lowercase().contains(&filter)
                    || c.short_name.to_lowercase().contains(&filter)
                    || c.sub_label.to_lowercase().contains(&filter)
            })
            .collect();

        let use_short = self.live_device_filter.is_some();
        lv_clear(self.controls.lv_cameras);
        for (i, cam) in self.displayed_cameras.iter().enumerate() {
            let is_playing = self
                .slots
                .iter()
                .any(|s| s.worker.is_some() && s.cam_item.as_ref().map(|x| x.key.as_str()) == Some(&cam.key));
            let mut st = if !cam.online {
                "Offline".to_string()
            } else if is_playing {
                "Đang xem".to_string()
            } else {
                "Online".to_string()
            };
            if cam.recording == RecordingStatus::Recording {
                st.push_str(" •REC");
            }
            if cam.motion == MotionStatus::Alarming {
                st.push_str(" •CĐ!");
            }
            let display_name = if use_short { &cam.short_name } else { &cam.name };
            lv_add_row(self.controls.lv_cameras, i as i32, &[display_name, &st]);
        }
    }

    unsafe fn refresh_devices_table(&mut self) {
        lv_clear(self.controls.lv_devices);
        self.device_rows.clear();
        let mut row = 0i32;
        for dev in &self.config.devices {
            let st = if let Some(s) = self.device_states.get(&dev.id) {
                format!("Online ({} kênh, {})", s.channels.len(), s.info.product_model)
            } else if let Some(e) = self.device_errors.get(&dev.id) {
                format!("Lỗi: {e}")
            } else if self.device_syncing.get(&dev.id).copied().unwrap_or(false) {
                "Đang kết nối...".to_string()
            } else {
                "Chưa đồng bộ".to_string()
            };
            let proto_lbl = match self
                .device_protocols
                .get(&dev.id)
                .copied()
                .unwrap_or(dev.protocol)
            {
                DeviceProtocol::Auto => match detect_protocol_hint(&dev.web_url) {
                    DeviceProtocol::Auto => "NVR",
                    hinted => hinted.label_vi(),
                },
                p => p.label_vi(),
            };
            let acc_lbl = if dev.remember_password && !dev.password.is_empty() {
                format!("{} (mã hóa)", dev.username)
            } else if dev.remember_password {
                format!("{} (cần nhập MK)", dev.username)
            } else {
                format!("{} (không lưu)", dev.username)
            };
            lv_add_row(
                self.controls.lv_devices,
                row,
                &[proto_lbl, &dev.name, &dev.web_url, &acc_lbl, &st],
            );
            self.device_rows.push(DeviceRowKind::Nvr(dev.id.clone()));
            row += 1;
        }
        for cam in &self.config.custom_cameras {
            let acc_lbl = if cam.remember_password && !cam.password.is_empty() {
                format!("{} (mã hóa)", cam.username)
            } else if cam.remember_password {
                format!("{} (cần nhập MK)", cam.username)
            } else {
                format!("{} (không lưu)", cam.username)
            };
            lv_add_row(
                self.controls.lv_devices,
                row,
                &["RTSP", &cam.name, &cam.rtsp_main_url, &acc_lbl, &cam.group],
            );
            self.device_rows.push(DeviceRowKind::Custom(cam.id.clone()));
            row += 1;
        }
    }

    unsafe fn refresh_channels_table(&mut self) {
        lv_clear(self.controls.lv_channels);
        self.displayed_channels.clear();
        let Some(dev_id) = self.selected_device_id.clone() else {
            return;
        };
        let Some(dev) = self.config.devices.iter().find(|d| d.id == dev_id).cloned() else {
            return;
        };
        let Some(state) = self.device_states.get(&dev_id) else {
            return;
        };

        set_hwnd_text(
            self.controls.lbl_mgr_chls,
            &format!(
                "Danh sách Kênh trên {} (tối đa {} Analog + {} IP)",
                dev.name, state.info.analog_max, state.info.ip_max
            ),
        );

        for (i, ch) in state.channels.iter().enumerate() {
            let num = format!("CH{:02}", ch.channel_num);
            let online = if ch.online { "Online" } else { "Offline" };
            let enc = if ch.sub_codec.is_empty() {
                "-".to_string()
            } else {
                format!("{} {} {}fps", ch.sub_codec, ch.sub_res, ch.sub_fps)
            };
            lv_add_row(
                self.controls.lv_channels,
                i as i32,
                &[
                    &num,
                    &ch.name,
                    ch.chl_type.label_vi(),
                    online,
                    ch.recording_status.label_vi(),
                    ch.motion_status.label_vi(),
                    &enc,
                    &ch.rtsp_main_url,
                ],
            );
            self.displayed_channels.push((dev.clone(), ch.clone()));
        }
    }

    unsafe fn refresh_system_info(&self) {
        let hw = SystemResources::probe();
        let cfg_path = AppConfig::config_path();
        let mut text = format!(
            "=== Thông tin Ứng dụng ===\r\n\
             Phần mềm: RustCam VMS v{} (Native Win32 x86 — Windows 7 SP1 → Windows 11)\r\n\
             Chuẩn hỗ trợ: Hikvision ISAPI • Dahua/KBVision CGI • TVT NVMS-9000 • ONVIF Profile S/G • RTSP H.264\r\n\
             File cấu hình: {} (Mã hóa mật khẩu di động ChaCha20-HMAC-SHA256)\r\n\
             Thư mục lưu trữ: Ảnh chụp '{}'  |  Video ghi hình '{}'\r\n\
             Phím tắt: F1 Hướng dẫn  •  F5 Làm mới  •  F11 Toàn màn hình (ESC thoát)\r\n\r\n\
             === Tài nguyên máy tính hiện tại ===\r\n\
             CPU: {} nhân   |   RAM trống: {:.1} / {:.1} GB (đang dùng {}%)\r\n\
             Phân loại: {}   |   Số camera tối đa khuyến nghị: {}\r\n\r\n",
            env!("CARGO_PKG_VERSION"),
            cfg_path.display(),
            self.config.snapshots_dir,
            self.config.recordings_dir,
            hw.cpu_cores,
            hw.avail_ram_mb as f64 / 1024.0,
            hw.total_ram_mb as f64 / 1024.0,
            hw.memory_load_pct,
            hw.tier_label_vi,
            hw.max_cameras
        );
        lv_clear(self.controls.lv_disks);
        let mut disk_row = 0i32;

        if self.device_states.is_empty() {
            text.push_str("Chưa có dữ liệu từ đầu ghi. Vui lòng nhấn 'Làm mới'.");
        } else {
            for dev in &self.config.devices {
                if let Some(state) = self.device_states.get(&dev.id) {
                    let i = &state.info;
                    text.push_str(&format!(
                        "Thiết bị: {} ({}:{})\r\n\
                         Model: {}   |   Serial (SN): {}\r\n\
                         Firmware: {}   |   Hardware: {}\r\n\
                         Kernel: {}   |   Chuẩn video: {}\r\n\
                         Cổng HTTP: {}   |   Cổng RTSP: {}   |   Cổng Data: {}\r\n\
                         Kênh tối đa: {} ({} Analog + {} IP)\r\n\
                         Băng thông: {} Mb (đang dùng: {} Kb)\r\n\
                         Âm thanh: {} ngõ vào   |   Đàm thoại 2 chiều: {}\r\n\r\n",
                        dev.name,
                        dev.host,
                        dev.http_port,
                        i.product_model,
                        i.serial_number,
                        i.firmware_version,
                        i.hardware_version,
                        i.kernel_version,
                        i.video_type,
                        i.http_port,
                        i.rtsp_port,
                        i.data_port,
                        i.total_max,
                        i.analog_max,
                        i.ip_max,
                        i.bandwidth_mb,
                        i.used_bandwidth_kb,
                        i.audio_in_num,
                        if i.support_talk { "Có" } else { "Không" }
                    ));

                    let multi = self.config.devices.len() > 1;
                    let host_tag = short_host(&dev.host);
                    for d in &state.disks {
                        let slot_lbl = if multi {
                            format!("[{host_tag}] {}", d.slot)
                        } else {
                            d.slot.clone()
                        };
                        lv_add_row(
                            self.controls.lv_disks,
                            disk_row,
                            &[
                                &slot_lbl,
                                &d.model,
                                &d.serial,
                                &d.size_human(),
                                &d.status_vi(),
                            ],
                        );
                        disk_row += 1;
                    }
                }
            }
        }
        set_hwnd_text(self.controls.edt_sys_info, &text);
    }

    unsafe fn refresh_media_library(&mut self) {
        let mut entries = Vec::new();
        scan_media_dir(&self.config.snapshots_dir, false, &mut entries);
        scan_media_dir(&self.config.recordings_dir, true, &mut entries);
        entries.sort_by(|a, b| b.modified_str.cmp(&a.modified_str));
        self.media_entries = entries;

        lv_clear(self.controls.lv_media);
        for (i, e) in self.media_entries.iter().enumerate() {
            lv_add_row(
                self.controls.lv_media,
                i as i32,
                &[
                    if e.is_video { "MP4" } else { "PNG" },
                    &e.name,
                    &format_size(e.size_bytes),
                    &e.modified_str,
                ],
            );
        }
        set_hwnd_text(
            self.controls.lbl_media_title,
            &format!(
                "Thư viện Ảnh chụp (PNG) & Video (MP4) — {} file",
                self.media_entries.len()
            ),
        );
    }

    fn allow_auto_quad_hd(&self) -> bool {
        !self.low_cpu.load(Ordering::Relaxed) && self.hw_max_cameras >= 16
    }

    unsafe fn start_camera_in_slot(&mut self, slot_idx: usize, cam: UnifiedCameraItem) {
        if slot_idx >= self.slots.len() {
            return;
        }
        let use_main = self.slots[slot_idx]
            .override_main
            .unwrap_or_else(|| self.stream_profile.use_main(self.grid_layout, self.allow_auto_quad_hd()));
        let url = if use_main {
            cam.rtsp_main_url.clone()
        } else {
            cam.rtsp_sub_url.clone()
        };
        let fallback_url = if !use_main && cam.sub_is_auto_derived {
            Some(cam.rtsp_main_url.clone())
        } else {
            None
        };

        let prev_same_cam_frame = if self.slots[slot_idx]
            .cam_item
            .as_ref()
            .map(|c| c.key == cam.key)
            .unwrap_or(false)
        {
            self.slots[slot_idx].cached_frame.take()
        } else {
            None
        };
        self.slots[slot_idx].clear();
        let worker = StreamWorkerHandle::start_with_fallback(
            cam.key.clone(),
            cam.name.clone(),
            url,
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
            self.config.snapshots_dir.clone(),
            self.config.recordings_dir.clone(),
            Arc::clone(&self.low_cpu),
            Some(self.make_notify_cb()),
        );
        self.slots[slot_idx].worker = Some(worker);
        self.slots[slot_idx].cached_frame = prev_same_cam_frame;
        self.slots[slot_idx].cam_item = Some(cam);
        self.slots[slot_idx].override_main = Some(use_main);
        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
    }

    unsafe fn assign_camera_to_selected_slot(&mut self, cam: UnifiedCameraItem) {
        let base_layout = self.prev_layout_before_max.unwrap_or(self.grid_layout);
        let visible_cnt = base_layout
            .count()
            .max(self.grid_layout.count())
            .min(self.slots.len());
        if visible_cnt == 0 {
            return;
        }
        let target = self
            .maximized_slot
            .unwrap_or_else(|| self.selected_slot.min(visible_cnt - 1));

        let same_tile_active = self.slots[target]
            .cam_item
            .as_ref()
            .map(|x| x.key.as_str())
            == Some(cam.key.as_str())
            && self.slots[target]
                .worker
                .as_ref()
                .map(|w| {
                    w.shared
                        .lock()
                        .map(|s| !matches!(s.status, StreamStatus::Error(_) | StreamStatus::Stopped))
                        .unwrap_or(false)
                })
                .unwrap_or(false);
        if same_tile_active {
            self.selected_slot = target;
            let _ = InvalidateRect(self.controls.grid_canvas, None, false);
            return;
        }

        if self.slots[target].is_recording() {
            self.set_status(&format!(
                "Ô {} đang ghi hình MP4 — hãy dừng ghi hình hoặc chọn ô khác.",
                target + 1
            ));
            return;
        }

        let dup_idx = (0..visible_cnt).find(|&idx| {
            idx != target
                && self.slots[idx]
                    .cam_item
                    .as_ref()
                    .map(|x| x.key.as_str())
                    == Some(cam.key.as_str())
        });
        if let Some(d_idx) = dup_idx {
            if self.slots[d_idx].is_recording() {
                self.set_status(&format!(
                    "Camera '{}' đang ghi hình MP4 ở ô {} — hãy dừng ghi hình trước khi chuyển ô.",
                    cam.name,
                    d_idx + 1
                ));
                return;
            }
        }

        self.clear_restore_slot(target);
        self.initial_saved_slot_keys.clear();
        self.initial_saved_maximized = None;
        let evicted_target_key = self.slots[target].cam_item.as_ref().map(|c| c.key.clone());
        let dup_orig_dev_id = cam.device_id.clone();

        let desired_main = if self.maximized_slot == Some(target) {
            match self.stream_profile {
                StreamProfile::Auto | StreamProfile::Main => true,
                StreamProfile::Sub => false,
            }
        } else {
            self.stream_profile.use_main(self.grid_layout, self.allow_auto_quad_hd())
        };

        let cap = self.device_max_streams(&cam.device_id);
        let mut cap_evicted_slot: Option<usize> = None;
        if dup_idx.is_none() && self.maximized_slot.is_none() {
            let active_for_dev = self.slots[..visible_cnt]
                .iter()
                .enumerate()
                .filter(|(idx, s)| {
                    *idx != target
                        && s.worker.is_some()
                        && s.cam_item.as_ref().map(|x| x.device_id.as_str())
                            == Some(cam.device_id.as_str())
                })
                .count();
            if active_for_dev >= cap {
                if let Some(evict_idx) = (0..visible_cnt).find(|&idx| {
                    idx != target
                        && self.slots[idx].worker.is_some()
                        && !self.slots[idx].is_recording()
                        && self.slots[idx]
                            .cam_item
                            .as_ref()
                            .map(|x| x.device_id.as_str())
                            == Some(cam.device_id.as_str())
                }) {
                    self.clear_restore_slot(evict_idx);
                    self.slots[evict_idx].clear();
                    cap_evicted_slot = Some(evict_idx);
                } else {
                    self.set_status(&format!(
                        "Đầu ghi này đã đạt tối đa {cap} kênh đang ghi hình — không thể mở thêm."
                    ));
                    return;
                }
            }
        }

        let can_move_live_worker = dup_idx
            .and_then(|d_idx| self.slots[d_idx].worker.as_ref())
            .map(|w| {
                w.is_main_stream == desired_main
                    && w.shared
                        .lock()
                        .map(|s| !matches!(s.status, StreamStatus::Error(_) | StreamStatus::Stopped))
                        .unwrap_or(false)
            })
            .unwrap_or(false);

        if let Some(d_idx) = dup_idx {
            if can_move_live_worker {
                self.clear_restore_slot(d_idx);
                let moved_worker = self.slots[d_idx].worker.take();
                let moved_frame = self.slots[d_idx].cached_frame.take();
                let moved_seq = self.slots[d_idx].cached_seq;
                self.slots[d_idx].clear();

                self.clear_restore_slot(target);
                self.slots[target].clear();
                self.slots[target].worker = moved_worker;
                self.slots[target].cam_item = Some(cam.clone());
                self.slots[target].override_main = Some(desired_main);
                self.slots[target].cached_frame = moved_frame;
                self.slots[target].cached_seq = moved_seq;
                self.slots[target].painted_meta = None;
            } else {
                self.clear_restore_slot(d_idx);
                self.slots[d_idx].clear();
                self.clear_restore_slot(target);
                self.slots[target].override_main = Some(desired_main);
                self.start_camera_in_slot(target, cam.clone());
            }
        } else {
            self.clear_restore_slot(target);
            self.slots[target].override_main = Some(desired_main);
            self.start_camera_in_slot(target, cam.clone());
        }
        self.selected_slot = target;

        if let Some(d_idx) = dup_idx {
            let used_keys: HashSet<String> = self.slots[..visible_cnt]
                .iter()
                .filter_map(|s| s.cam_item.as_ref().map(|c| c.key.clone()))
                .collect();
            let mut per_dev_used: HashMap<String, usize> = HashMap::new();
            for s in &self.slots[..visible_cnt] {
                let counted = if self.maximized_slot.is_some() {
                    s.cam_item.is_some()
                } else {
                    s.worker.is_some()
                };
                if counted {
                    if let Some(ref c) = s.cam_item {
                        *per_dev_used.entry(c.device_id.clone()).or_insert(0) += 1;
                    }
                }
            }
            let displayed_order: HashMap<String, usize> = self
                .displayed_cameras
                .iter()
                .enumerate()
                .map(|(i, c)| (c.key.clone(), i))
                .collect();
            let all_cams = self.unified_cameras();

            let replacement = all_cams
                .iter()
                .enumerate()
                .filter(|(_, cand)| {
                    cand.online
                        && !used_keys.contains(&cand.key)
                        && per_dev_used.get(&cand.device_id).copied().unwrap_or(0)
                            < self.device_max_streams(&cand.device_id)
                })
                .min_by_key(|(all_idx, cand)| {
                    let evicted_penalty =
                        if Some(cand.key.as_str()) != evicted_target_key.as_deref() {
                            0u8
                        } else {
                            1u8
                        };
                    let source_tier = if displayed_order.contains_key(&cand.key) {
                        0u8
                    } else if cand.device_id == dup_orig_dev_id {
                        1u8
                    } else {
                        2u8
                    };
                    let order_idx = displayed_order
                        .get(&cand.key)
                        .copied()
                        .unwrap_or(*all_idx);
                    (evicted_penalty, source_tier, order_idx)
                })
                .map(|(_, cand)| cand.clone());

            if let Some(rep_cam) = replacement {
                let rep_name = rep_cam.name.clone();
                if self.maximized_slot.is_some() {
                    self.slots[d_idx].clear();
                    self.slots[d_idx].cam_item = Some(rep_cam);
                } else {
                    self.slots[d_idx].override_main = None;
                    self.start_camera_in_slot(d_idx, rep_cam);
                }
                self.selected_slot = target;
                self.set_status(&format!(
                    "Đã hiển thị '{}' tại ô {} (ô {} tự thay bằng '{}').",
                    cam.name,
                    target + 1,
                    d_idx + 1,
                    rep_name
                ));
            } else {
                self.set_status(&format!(
                    "Đã chuyển '{}' sang ô {} (không còn camera chưa hiển thị nào khác cho ô {}).",
                    cam.name,
                    target + 1,
                    d_idx + 1
                ));
            }
        } else if let Some(ev_idx) = cap_evicted_slot {
            self.set_status(&format!(
                "Đang hiển thị '{}' tại ô {} (tự ngắt ô {} để giữ trần {cap} luồng của đầu ghi).",
                cam.name,
                target + 1,
                ev_idx + 1
            ));
        } else {
            self.set_status(&format!(
                "Đang hiển thị '{}' tại ô {}.",
                cam.name,
                target + 1
            ));
        }

        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
    }

    unsafe fn switch_slot_stream(&mut self, slot_idx: usize, to_main: bool) {
        if let Some(cam) = self.slots.get(slot_idx).and_then(|s| s.cam_item.clone()) {
            self.slots[slot_idx].override_main = Some(to_main);
            self.start_camera_in_slot(slot_idx, cam);
        }
    }

    unsafe fn apply_stream_profile_to_active(&mut self) {
        if let Some(m) = self.maximized_slot {
            let use_main = match self.stream_profile {
                StreamProfile::Auto | StreamProfile::Main => true,
                StreamProfile::Sub => false,
            };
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
        let use_main = self.stream_profile.use_main(self.grid_layout, self.allow_auto_quad_hd());
        let visible = self.grid_layout.count().min(self.slots.len());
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

    unsafe fn refresh_auto_grid_measurement(&mut self, allow_auto_low_cpu: bool) {
        let ((rows, cols), hw, work_vid_w, work_vid_h) = compute_auto_screen_hw_grid(self.hwnd_main);
        self.auto_measured_grid = (rows, cols);
        self.hw_max_cameras = hw.max_cameras;

        if allow_auto_low_cpu && hw.max_cameras <= 9 {
            self.low_cpu.store(true, Ordering::Relaxed);
            SendMessageW(
                self.controls.chk_low_cpu,
                BM_SETCHECK,
                WPARAM(BST_CHECKED),
                LPARAM(0),
            );
        }

        set_hwnd_text(self.controls.btn_layout_auto, &format!("{cols}×{rows}"));

        for (btn, dim, count) in [
            (self.controls.btn_layout_4, 2usize, 4usize),
            (self.controls.btn_layout_9, 3usize, 9usize),
            (self.controls.btn_layout_16, 4usize, 16usize),
        ] {
            let (tw, th) = tile_size_for_grid(work_vid_w, work_vid_h, dim, dim);
            let allowed = count <= hw.max_cameras && tw >= HARD_MIN_TILE_W && th >= HARD_MIN_TILE_H;
            let _ = EnableWindow(btn, allowed);
        }
    }

    unsafe fn resume_visible_paused_slots(&mut self) {
        let visible_indices: Vec<usize> = if let Some(m) = self.maximized_slot {
            if m < self.slots.len() {
                vec![m]
            } else {
                Vec::new()
            }
        } else {
            (0..self.grid_layout.count().min(self.slots.len())).collect()
        };

        let mut per_dev_used: HashMap<String, usize> = HashMap::new();
        for &i in &visible_indices {
            if self.slots[i].worker.is_some() {
                if let Some(ref cam) = self.slots[i].cam_item {
                    *per_dev_used.entry(cam.device_id.clone()).or_insert(0) += 1;
                }
            }
        }

        let mut to_resume = Vec::new();
        let mut capped_dev_note: Option<(String, usize)> = None;
        for &i in &visible_indices {
            if self.slots[i].worker.is_none() {
                if let Some(cam) = self.slots[i].cam_item.clone() {
                    let cap = self.device_max_streams(&cam.device_id);
                    let used = per_dev_used.get(&cam.device_id).copied().unwrap_or(0);
                    if used >= cap {
                        if capped_dev_note.is_none() {
                            let dev_name = self
                                .config
                                .devices
                                .iter()
                                .find(|d| d.id == cam.device_id)
                                .map(|d| d.name.clone())
                                .unwrap_or_else(|| cam.device_id.clone());
                            capped_dev_note = Some((dev_name, cap));
                        }
                        continue;
                    }
                    per_dev_used.insert(cam.device_id.clone(), used + 1);
                    to_resume.push((i, cam));
                }
            }
        }

        for (i, cam) in to_resume {
            self.slots[i].override_main = None;
            self.start_camera_in_slot(i, cam);
        }

        if let Some((dev_name, cap)) = capped_dev_note {
            self.set_status(&format!(
                "Tự động giới hạn tối đa {cap} kênh đồng thời trên {dev_name} để giữ đầu ghi ổn định."
            ));
        }
    }

    unsafe fn invalidate_dirty_grid_tiles(&self) {
        let mut rc = RECT::default();
        let _ = GetClientRect(self.controls.grid_canvas, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        let (rows, cols) = if self.maximized_slot.is_some() {
            (1, 1)
        } else {
            self.grid_layout.dims()
        };
        let dense = rows * cols > 16;
        let gap = dp(if dense { 2 } else { 4 });
        let cell_w = ((w - gap * (cols as i32 - 1)) / cols as i32).max(20);
        let cell_h = ((h - gap * (rows as i32 - 1)) / rows as i32).max(20);

        let mut any_dirty = false;
        for r in 0..rows {
            for c in 0..cols {
                let slot_idx = self.maximized_slot.unwrap_or(r * cols + c);
                let slot = &self.slots[slot_idx];
                let is_dirty = match (&slot.worker, &slot.painted_meta) {
                    (_, None) => true,
                    (Some(worker), Some(meta)) => match worker.shared.try_lock() {
                        Ok(sh) => {
                            let toast_active = sh
                                .last_message
                                .as_ref()
                                .map(|(_, ts)| ts.elapsed() < Duration::from_secs(4))
                                .unwrap_or(false);
                            let fps_tenths = (sh.metrics.fps * 10.0) as u32;
                            sh.frame_seq != slot.cached_seq
                                || toast_active
                                || meta.toast_msg.is_some() != toast_active
                                || meta.is_rec != sh.is_recording
                                || meta.fps_tenths != fps_tenths
                                || meta.kbps != sh.metrics.bitrate_kbps
                        }
                        Err(_) => true,
                    },
                    (None, Some(meta)) => meta.has_worker,
                };
                if is_dirty {
                    let x = c as i32 * (cell_w + gap);
                    let y = r as i32 * (cell_h + gap);
                    let cell_rect = RECT {
                        left: x,
                        top: y,
                        right: x + cell_w,
                        bottom: y + cell_h,
                    };
                    let _ = InvalidateRect(self.controls.grid_canvas, Some(&cell_rect), false);
                    any_dirty = true;
                }
            }
        }
        if !any_dirty {
            let _ = InvalidateRect(self.controls.grid_canvas, None, false);
        }
    }

    unsafe fn sync_layout_buttons_ui(&self) {
        let layout = self.grid_layout;
        set_ctrl_font(
            self.controls.btn_layout_1,
            if layout == GridLayout::OneByOne {
                self.font_bold
            } else {
                self.font_normal
            },
        );
        set_ctrl_font(
            self.controls.btn_layout_4,
            if layout == GridLayout::TwoByTwo {
                self.font_bold
            } else {
                self.font_normal
            },
        );
        set_ctrl_font(
            self.controls.btn_layout_9,
            if layout == GridLayout::ThreeByThree {
                self.font_bold
            } else {
                self.font_normal
            },
        );
        set_ctrl_font(
            self.controls.btn_layout_16,
            if layout == GridLayout::FourByFour {
                self.font_bold
            } else {
                self.font_normal
            },
        );
        set_ctrl_font(
            self.controls.btn_layout_auto,
            if matches!(layout, GridLayout::Custom { .. }) {
                self.font_bold
            } else {
                self.font_normal
            },
        );
        set_hwnd_text(
            self.controls.btn_play_grid,
            &format!("Phát tất cả ({})", layout.count()),
        );
    }

    fn cancel_pending_restore(&mut self) {
        self.pending_restore_slots.clear();
        self.initial_saved_slot_keys.clear();
        self.initial_saved_maximized = None;
        self.restore_fallback_slots.clear();
        self.pending_restore_maximized = None;
        self.restore_in_progress = false;
    }

    fn clear_restore_slot(&mut self, idx: usize) {
        if let Some(slot) = self.pending_restore_slots.get_mut(idx) {
            *slot = None;
        }
        self.restore_fallback_slots.retain(|(i, _)| *i != idx);
    }

    unsafe fn save_view_session(&mut self) {
        let base_layout = self.prev_layout_before_max.unwrap_or(self.grid_layout);
        let (grid_rows, grid_cols) = base_layout.dims();
        let visible_count = base_layout.count().min(self.slots.len());
        let mut slot_camera_keys: Vec<Option<String>> = Vec::with_capacity(visible_count);
        for i in 0..visible_count {
            let key = if self.slots[i].worker.is_some()
                || ((self.maximized_slot.is_some() || self.suspended_by_minimize)
                    && self.slots[i].cam_item.is_some())
            {
                self.slots[i].cam_item.as_ref().map(|c| c.key.clone())
            } else if let Some(Some(pending_key)) = self.pending_restore_slots.get(i) {
                Some(pending_key.clone())
            } else {
                None
            };
            slot_camera_keys.push(key);
        }
        while slot_camera_keys.last().map(|k| k.is_none()).unwrap_or(false) {
            slot_camera_keys.pop();
        }
        let mut maximized_slot = self.maximized_slot.filter(|&m| m < visible_count);
        if slot_camera_keys.is_empty() && !self.initial_saved_slot_keys.is_empty() {
            slot_camera_keys = self.initial_saved_slot_keys.clone();
            maximized_slot = self.initial_saved_maximized;
        }
        let window_maximized = if self.is_fullscreen {
            (self.saved_window_style & (WS_MAXIMIZE.0 as i32)) != 0
        } else {
            IsZoomed(self.hwnd_main).as_bool()
        };
        let stream_profile = match self.stream_profile {
            StreamProfile::Sub => "Sub",
            StreamProfile::Main => "Main",
            StreamProfile::Auto => "Auto",
        }
        .to_string();
        self.config.view_session = Some(ViewSessionConfig {
            grid_rows,
            grid_cols,
            selected_slot: self.selected_slot.min(visible_count.saturating_sub(1)),
            maximized_slot,
            stream_profile,
            low_cpu: self.low_cpu.load(Ordering::Relaxed),
            device_filter: self.live_device_filter.clone(),
            window_maximized,
            slot_camera_keys,
        });
        let _ = self.config.save();
        self.session_saved_on_close = true;
    }

    unsafe fn try_apply_pending_restore(&mut self) {
        if !self.restore_in_progress {
            return;
        }
        let all_cams = self.unified_cameras();
        let cam_by_key: HashMap<String, UnifiedCameraItem> = all_cams
            .iter()
            .cloned()
            .map(|c| (c.key.clone(), c))
            .collect();
        let visible_count = self.grid_layout.count().min(self.slots.len());

        let mut per_dev_used: HashMap<String, usize> = HashMap::new();
        for s in &self.slots[..visible_count] {
            if s.worker.is_some() {
                if let Some(ref cam) = s.cam_item {
                    *per_dev_used.entry(cam.device_id.clone()).or_insert(0) += 1;
                }
            }
        }

        // Pass 1: Restore exact saved cameras for devices that are ready.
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

        // Pass 2: Once all enabled DVRs have finished initial sync/login, replace dead slots.
        let any_still_syncing = self.config.devices.iter().any(|d| {
            d.enabled
                && (self.device_syncing.get(&d.id).copied().unwrap_or(false)
                    || (!self.initial_login_prompts_done && d.password.is_empty()))
        });
        let all_pending_resolved = self
            .pending_restore_slots
            .iter()
            .take(visible_count)
            .all(|k| k.is_none());

        if !any_still_syncing && all_pending_resolved {
            let any_online_cam = all_cams.iter().any(|c| c.online);
            if !any_online_cam && !self.initial_saved_slot_keys.is_empty() {
                // Launched completely offline — keep saved session intact so auto-reconnect
                // restores the exact layout once the network/DVR comes back.
                self.pending_restore_slots = self.initial_saved_slot_keys.clone();
                self.restore_fallback_slots.clear();
                self.set_status(
                    "Đang mất mạng / chưa kết nối được đầu ghi — đã giữ nguyên bố cục đã lưu và sẽ tự thử lại.",
                );
                return;
            }
            if !self.restore_fallback_slots.is_empty() {
                let mut used_keys: HashSet<String> = self.slots[..visible_count]
                    .iter()
                    .filter(|s| s.worker.is_some())
                    .filter_map(|s| s.cam_item.as_ref().map(|c| c.key.clone()))
                    .collect();
                let fallbacks = std::mem::take(&mut self.restore_fallback_slots);
                for (slot_idx, orig_dev_id) in fallbacks {
                    if slot_idx >= visible_count || self.slots[slot_idx].worker.is_some() {
                        continue;
                    }
                    let best = all_cams
                        .iter()
                        .enumerate()
                        .filter(|(_, cam)| {
                            cam.online
                                && !used_keys.contains(&cam.key)
                                && per_dev_used.get(&cam.device_id).copied().unwrap_or(0)
                                    < self.device_max_streams(&cam.device_id)
                        })
                        .min_by_key(|(idx, cam)| {
                            let tier = if cam.device_id == orig_dev_id {
                                0u8
                            } else if self.live_device_filter.as_deref()
                                == Some(cam.device_id.as_str())
                            {
                                1u8
                            } else {
                                2u8
                            };
                            (tier, *idx)
                        })
                        .map(|(_, cam)| cam.clone());
                    if let Some(cam) = best {
                        used_keys.insert(cam.key.clone());
                        *per_dev_used.entry(cam.device_id.clone()).or_insert(0) += 1;
                        self.slots[slot_idx].override_main = None;
                        self.start_camera_in_slot(slot_idx, cam);
                        self.restore_replaced_count += 1;
                    }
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

            let (rows, cols) = self.prev_layout_before_max.unwrap_or(self.grid_layout).dims();
            if self.restore_replaced_count > 0 {
                self.set_status(&format!(
                    "Đã khôi phục lưới {cols}×{rows}: giữ nguyên {} kênh, tự thay {} kênh (đầu ghi tắt/kênh offline).",
                    self.restore_kept_count, self.restore_replaced_count
                ));
            } else if self.restore_kept_count > 0 {
                self.set_status(&format!(
                    "Đã khôi phục nguyên trạng lưới {cols}×{rows} ({} kênh).",
                    self.restore_kept_count
                ));
            }
        }
    }

    unsafe fn set_layout(&mut self, layout: GridLayout) {
        self.cancel_pending_restore();
        self.maximized_slot = None;
        self.prev_layout_before_max = None;
        self.grid_layout = layout;
        let new_count = layout.count().min(self.slots.len());
        for slot in &mut self.slots[new_count..] {
            slot.clear();
        }
        self.resume_visible_paused_slots();
        if new_count > 0 {
            self.selected_slot = self.selected_slot.min(new_count - 1);
        }
        self.sync_layout_buttons_ui();
        if self.stream_profile == StreamProfile::Auto {
            self.apply_stream_profile_to_active();
        }
        let hw = SystemResources::probe();
        if layout.count() > hw.max_cameras {
            self.set_status(&format!(
                "Cảnh báo: {} ô vượt quá mức khuyến nghị ({} camera cho CPU {} nhân / RAM trống {:.1} GB). Hãy bật 'Tiết kiệm CPU'.",
                layout.count(),
                hw.max_cameras,
                hw.cpu_cores,
                hw.avail_ram_mb as f64 / 1024.0
            ));
        }
        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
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

    unsafe fn play_first_n_cameras(&mut self, count: usize) {
        self.cancel_pending_restore();
        let dev_filter = self.live_device_filter.as_deref();
        let mut cams: Vec<UnifiedCameraItem> = self
            .unified_cameras()
            .into_iter()
            .filter(|c| match dev_filter {
                Some(id) => c.device_id == id,
                None => true,
            })
            .collect();
        cams.sort_by_key(|c| !c.online);

        let max_slots = count.min(self.slots.len());
        let mut per_dev_used: HashMap<String, usize> = HashMap::new();
        let mut selected: Vec<UnifiedCameraItem> = Vec::with_capacity(max_slots);
        let mut capped_dev_note: Option<(String, usize)> = None;

        for cam in cams {
            if selected.len() >= max_slots {
                break;
            }
            let cap = self.device_max_streams(&cam.device_id);
            let used = per_dev_used.get(&cam.device_id).copied().unwrap_or(0);
            if used >= cap {
                if capped_dev_note.is_none() {
                    let dev_name = self
                        .config
                        .devices
                        .iter()
                        .find(|d| d.id == cam.device_id)
                        .map(|d| d.name.clone())
                        .unwrap_or_else(|| cam.device_id.clone());
                    capped_dev_note = Some((dev_name, cap));
                }
                continue;
            }
            per_dev_used.insert(cam.device_id.clone(), used + 1);
            selected.push(cam);
        }

        let n = selected.len();
        for slot in &mut self.slots[n..] {
            slot.clear();
        }
        for (i, cam) in selected.into_iter().enumerate() {
            self.slots[i].override_main = None;
            self.start_camera_in_slot(i, cam);
        }
        let (rows, cols) = self.grid_layout.dims();
        if let Some((dev_name, cap)) = capped_dev_note {
            self.set_status(&format!(
                "Đang phát {n} camera (tự động giới hạn {cap} kênh đồng thời trên {dev_name} để đầu ghi chạy ổn định)."
            ));
        } else {
            self.set_status(&format!("Đang phát {n} camera (lưới {rows}×{cols})."));
        }
        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
    }

    unsafe fn stop_all_streams(&mut self) {
        self.cancel_pending_restore();
        for slot in &mut self.slots {
            slot.clear();
        }
        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
    }

    /// Signals every live stream, playback worker, TVT NVMS session, and pooled HTTP
    /// Keep-Alive socket to close cleanly in parallel so DVRs immediately release resources.
    unsafe fn shutdown_all_sessions(&mut self) {
        if self.sessions_shut_down {
            return;
        }
        self.sessions_shut_down = true;

        let mut join_handles = Vec::new();
        for slot in &mut self.slots {
            if let Some(mut w) = slot.worker.take() {
                if let Some(jh) = w.take_join_handle_for_stop() {
                    join_handles.push(jh);
                }
            }
            slot.cam_item = None;
            slot.cached_frame = None;
        }
        if let Some(ref pb) = self.pb_worker {
            pb.signal_stop();
        }

        let mut logout_handles = Vec::new();
        for dev in &self.config.devices {
            let proto = self.device_protocols.get(&dev.id).copied();
            if self.device_states.contains_key(&dev.id)
                && proto == Some(DeviceProtocol::TvtNvms9000)
            {
                let dev_c = dev.clone();
                logout_handles.push(thread::spawn(move || {
                    nvr::logout_device(&dev_c, proto);
                }));
            }
        }

        for jh in join_handles {
            let _ = jh.join();
        }
        if let Some(mut pb) = self.pb_worker.take() {
            pb.stop_and_join();
        }
        for lh in logout_handles {
            let _ = lh.join();
        }
        camera_app::http_keepalive::close_all_pooled_connections();
    }

    unsafe fn toggle_maximize_slot(&mut self, idx: usize) {
        if self.maximized_slot == Some(idx) {
            self.maximized_slot = None;
            if let Some(prev) = self.prev_layout_before_max.take() {
                self.grid_layout = prev;
            }
            let visible = self.grid_layout.count().min(self.slots.len());
            for slot in &mut self.slots[visible..] {
                slot.clear();
            }
            if self.stream_profile == StreamProfile::Auto {
                let use_main = self.stream_profile.use_main(self.grid_layout, self.allow_auto_quad_hd());
                self.switch_slot_stream(idx, use_main);
            }
            self.resume_visible_paused_slots();
        } else {
            for i in 0..self.slots.len() {
                if i != idx {
                    let keep_for_rec = self.slots[i]
                        .worker
                        .as_ref()
                        .map(|w| w.is_recording())
                        .unwrap_or(false);
                    if !keep_for_rec && self.slots[i].worker.is_some() {
                        self.slots[i].pause_worker();
                    }
                }
            }
            self.prev_layout_before_max = Some(self.grid_layout);
            self.maximized_slot = Some(idx);
            self.selected_slot = idx;
            if self.stream_profile == StreamProfile::Auto {
                self.switch_slot_stream(idx, true);
            }
        }
        self.refresh_live_camera_list();
        self.update_rec_button_label();
        let _ = InvalidateRect(self.controls.grid_canvas, None, false);
    }

    fn active_slot_idx(&self) -> usize {
        self.maximized_slot.unwrap_or(self.selected_slot)
    }

    fn update_rec_button_label(&self) {
        let idx = self.active_slot_idx();
        let is_rec = self
            .slots
            .get(idx)
            .and_then(|s| s.worker.as_ref())
            .map(|w| w.is_recording())
            .unwrap_or(false);
        set_hwnd_text_if_changed(
            self.controls.btn_rec,
            if is_rec { "Dừng ghi MP4" } else { "Ghi hình MP4" },
        );
    }

    unsafe fn prepare_toggle_fullscreen(&mut self) -> (i32, RECT, bool, HWND) {
        if !self.is_fullscreen {
            let mut rc = RECT::default();
            let _ = GetWindowRect(self.hwnd_main, &mut rc);
            self.saved_window_rect = rc;
            self.saved_window_style = GetWindowLongW(self.hwnd_main, GWL_STYLE);
            let new_style =
                self.saved_window_style & !(WS_CAPTION.0 | 0x0004_0000 /* WS_THICKFRAME */) as i32;
            let (mon_rc, _) = get_monitor_metrics(self.hwnd_main);
            self.is_fullscreen = true;
            self.fullscreen_entered_at = Some(Instant::now());
            self.fs_mouse_active_at = Some(Instant::now());
            self.fs_last_mouse_pt = (-1, -1);
            self.fs_hover_exit_btn = false;
            (
                new_style,
                mon_rc,
                true,
                self.controls.btn_fullscreen,
            )
        } else {
            self.is_fullscreen = false;
            self.fullscreen_entered_at = None;
            self.fs_mouse_active_at = None;
            self.fs_last_mouse_pt = (-1, -1);
            self.fs_hover_exit_btn = false;
            (
                self.saved_window_style,
                self.saved_window_rect,
                false,
                self.controls.btn_fullscreen,
            )
        }
    }

    fn is_fs_exit_btn_visible(&self) -> bool {
        self.is_fullscreen
            && (self.fs_hover_exit_btn
                || (0..=dp(56)).contains(&self.fs_last_mouse_pt.1)
                || self
                    .fs_mouse_active_at
                    .map(|t| t.elapsed() < Duration::from_millis(3500))
                    .unwrap_or(false)
                || self
                    .fullscreen_entered_at
                    .map(|t| t.elapsed() < Duration::from_secs(4))
                    .unwrap_or(false))
    }

    unsafe fn apply_fullscreen_chrome(&mut self) {
        if self.is_fullscreen && self.pb_worker.is_some() {
            self.stop_playback();
        }
        let c = &self.controls;
        if self.is_fullscreen {
            self.active_tab = ActiveTab::LiveView;
            for h in [
                c.lbl_brand, c.btn_tab_live, c.btn_tab_pb, c.btn_tab_mgr, c.btn_tab_sys, c.btn_tab_media,
                c.lbl_top_status, c.btn_refresh, c.btn_fullscreen, c.btn_about, c.lbl_status_bar,
                c.lbl_device_filter, c.cmb_device_filter, c.lbl_search, c.edt_search,
                c.lbl_stream, c.cmb_stream, c.chk_low_cpu, c.chk_auto_start,
                c.btn_layout_1, c.btn_layout_4, c.btn_layout_9, c.btn_layout_16,
                c.btn_layout_auto,
                c.btn_play_grid, c.btn_stop_all, c.lv_cameras,
                c.btn_snap, c.btn_rec, c.btn_toggle_hd, c.btn_maximize, c.btn_close_tile,
                c.lbl_tile_hint,
                c.lbl_mgr_devs, c.lv_devices, c.btn_add_nvr, c.btn_add_custom,
                c.btn_edit_dev, c.btn_del_dev, c.btn_sync_dev,
                c.lbl_mgr_chls, c.lv_channels, c.btn_view_chl, c.btn_rename_osd,
                c.btn_copy_rtsp, c.btn_add_ip, c.btn_del_ip,
                c.lbl_sys_title, c.edt_sys_info, c.lbl_disk_title, c.lv_disks,
                c.lbl_media_title, c.lv_media, c.btn_media_open, c.btn_media_dir_snap,
                c.btn_media_dir_rec, c.btn_media_del, c.btn_media_reload, c.media_preview,
                c.lbl_pb_dev, c.cmb_pb_dev, c.lbl_pb_chl, c.cmb_pb_chl,
                c.lbl_pb_date, c.btn_pb_prev, c.edt_pb_date, c.btn_pb_next,
                c.btn_pb_search, c.btn_pb_open_web, c.lbl_pb_segs, c.lv_pb_segs,
                c.btn_pb_play_pause, c.btn_pb_stop, c.btn_pb_back30, c.btn_pb_fwd30,
                c.lbl_pb_speed, c.cmb_pb_speed, c.btn_pb_snap, c.btn_pb_rec,
                c.pb_canvas, c.pb_timeline,
            ] {
                show(h, false);
            }
            show(c.grid_canvas, true);
        } else {
            for h in [
                c.lbl_brand, c.btn_tab_live, c.btn_tab_pb, c.btn_tab_mgr, c.btn_tab_sys, c.btn_tab_media,
                c.lbl_top_status, c.btn_refresh, c.btn_fullscreen, c.btn_about, c.lbl_status_bar,
            ] {
                show(h, true);
            }
            self.switch_tab(self.active_tab);
        }
    }

    unsafe fn hit_test_grid_slot(&self, x: i32, y: i32) -> Option<usize> {
        if let Some(m) = self.maximized_slot {
            return Some(m);
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(self.controls.grid_canvas, &mut rc);
        let (rows, cols) = self.grid_layout.dims();
        let gap = dp(if rows * cols > 16 { 2 } else { 4 });
        let cell_w = ((rc.right - gap * (cols as i32 - 1)) / cols as i32).max(1);
        let cell_h = ((rc.bottom - gap * (rows as i32 - 1)) / rows as i32).max(1);
        let c = (x / (cell_w + gap)).clamp(0, cols as i32 - 1) as usize;
        let r = (y / (cell_h + gap)).clamp(0, rows as i32 - 1) as usize;
        Some(r * cols + c)
    }
}

unsafe fn compute_auto_screen_hw_grid(hwnd: HWND) -> ((usize, usize), SystemResources, i32, i32) {
    let (_, work_rc) = get_monitor_metrics(hwnd);
    let work_vid_w = (to_logical(work_rc.right - work_rc.left) - 266).max(400);
    let work_vid_h = (to_logical(work_rc.bottom - work_rc.top) - 116).max(300);
    let hw = SystemResources::probe();
    let grid = recommend_grid_for_area_and_hw(work_vid_w, work_vid_h, hw.max_cameras);
    (grid, hw, work_vid_w, work_vid_h)
}

unsafe fn get_monitor_metrics(hwnd: HWND) -> (RECT, RECT) {
    let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        return (mi.rcMonitor, mi.rcWork);
    }
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let sh = GetSystemMetrics(SM_CYSCREEN);
    let r = RECT {
        left: 0,
        top: 0,
        right: sw,
        bottom: sh,
    };
    (r, r)
}

unsafe fn blit_bgra_aspect(
    hdc: HDC,
    frame: &DecodedFrame,
    rect: RECT,
    fast_scale: bool,
) {
    let rw = rect.right - rect.left;
    let rh = rect.bottom - rect.top;
    if rw <= 2 || rh <= 2 || frame.width == 0 || frame.height == 0 {
        return;
    }

    let src_aspect = frame.width as f64 / frame.height as f64;
    let dst_aspect = rw as f64 / rh as f64;
    let (dw, dh) = if dst_aspect > src_aspect {
        ((rh as f64 * src_aspect) as i32, rh)
    } else {
        (rw, (rw as f64 / src_aspect) as i32)
    };
    let dx = rect.left + (rw - dw) / 2;
    let dy = rect.top + (rh - dh) / 2;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: frame.width as i32,
            biHeight: -(frame.height as i32), // Top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [Default::default(); 1],
    };

    SetStretchBltMode(hdc, if fast_scale { COLORONCOLOR } else { HALFTONE });
    if !fast_scale {
        let _ = SetBrushOrgEx(hdc, 0, 0, None);
    }
    StretchDIBits(
        hdc,
        dx,
        dy,
        dw,
        dh,
        0,
        0,
        frame.width as i32,
        frame.height as i32,
        Some(frame.bgra.as_ptr() as *const c_void),
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

fn fullscreen_exit_btn_rect(canvas_w: i32) -> RECT {
    let btn_w = dp(224).min((canvas_w - dp(20)).max(dp(140)));
    let bx = (canvas_w - btn_w) / 2;
    RECT {
        left: bx,
        top: dp(10),
        right: bx + btn_w,
        bottom: dp(42),
    }
}

fn pt_in_rect(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

unsafe extern "system" fn grid_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            with_app(|app| {
                if app.is_fullscreen && (x, y) != app.fs_last_mouse_pt {
                    let was_vis = app.is_fs_exit_btn_visible();
                    let was_hover = app.fs_hover_exit_btn;
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let btn_rc = fullscreen_exit_btn_rect((rc.right - rc.left).max(1));
                    app.fs_last_mouse_pt = (x, y);
                    app.fs_hover_exit_btn = pt_in_rect(btn_rc, x, y);
                    app.fs_mouse_active_at = Some(Instant::now());
                    let now_vis = app.is_fs_exit_btn_visible();
                    if was_vis != now_vis || was_hover != app.fs_hover_exit_btn {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let exit_fs_hwnd = with_app(|app| {
                if app.is_fullscreen {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let btn_rc = fullscreen_exit_btn_rect((rc.right - rc.left).max(1));
                    if (app.is_fs_exit_btn_visible() || y <= dp(56)) && pt_in_rect(btn_rc, x, y) {
                        return Some(app.hwnd_main);
                    }
                }
                if let Some(idx) = app.hit_test_grid_slot(x, y) {
                    app.selected_slot = idx;
                    app.update_rec_button_label();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                None
            })
            .flatten();
            if let Some(hwnd_main) = exit_fs_hwnd {
                toggle_fullscreen_outside_borrow(hwnd_main);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            with_app(|app| {
                if app.is_fullscreen {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let btn_rc = fullscreen_exit_btn_rect((rc.right - rc.left).max(1));
                    if pt_in_rect(btn_rc, x, y) {
                        return;
                    }
                }
                if let Some(idx) = app.hit_test_grid_slot(x, y) {
                    app.toggle_maximize_slot(idx);
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let ctx = with_app(|app| {
                if let Some(idx) = app.hit_test_grid_slot(x, y) {
                    app.selected_slot = idx;
                    app.update_rec_button_label();
                    let _ = InvalidateRect(hwnd, None, false);
                }
                let slot_idx = app.active_slot_idx();
                let has_worker = app
                    .slots
                    .get(slot_idx)
                    .and_then(|s| s.worker.as_ref())
                    .is_some();
                let is_rec = app
                    .slots
                    .get(slot_idx)
                    .map(|s| s.is_recording())
                    .unwrap_or(false);
                let is_main = app
                    .slots
                    .get(slot_idx)
                    .and_then(|s| s.worker.as_ref())
                    .map(|w| w.is_main_stream)
                    .unwrap_or(false);
                (
                    app.hwnd_main,
                    app.is_fullscreen,
                    app.maximized_slot.is_some(),
                    has_worker,
                    is_rec,
                    is_main,
                )
            });
            if let Some((hwnd_main, is_fs, is_max, has_worker, is_rec, is_main)) = ctx {
                if let Ok(hmenu) = CreatePopupMenu() {
                    let fs_lbl = wide(if is_fs {
                        "Thoát toàn màn hình (ESC / F11)"
                    } else {
                        "Toàn màn hình (F11)"
                    });
                    let _ = AppendMenuW(hmenu, MF_STRING, 1, PCWSTR(fs_lbl.as_ptr()));
                    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

                    let max_lbl = wide(if is_max {
                        "Thu nhỏ về khung lưới (Nhấp đúp)"
                    } else {
                        "Phóng to ô này (Nhấp đúp)"
                    });
                    let _ = AppendMenuW(hmenu, MF_STRING, 2, PCWSTR(max_lbl.as_ptr()));

                    if has_worker {
                        let stream_lbl = wide(if is_main {
                            "Chuyển sang luồng Phụ (SD)"
                        } else {
                            "Chuyển sang luồng Chính (HD)"
                        });
                        let snap_lbl = wide("Chụp ảnh PNG");
                        let rec_lbl = wide(if is_rec {
                            "Dừng ghi hình MP4"
                        } else {
                            "Ghi hình MP4"
                        });
                        let close_lbl = wide("Đóng ô camera này");
                        let _ = AppendMenuW(hmenu, MF_STRING, 3, PCWSTR(stream_lbl.as_ptr()));
                        let _ = AppendMenuW(hmenu, MF_STRING, 4, PCWSTR(snap_lbl.as_ptr()));
                        let _ = AppendMenuW(hmenu, MF_STRING, 5, PCWSTR(rec_lbl.as_ptr()));
                        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                        let _ = AppendMenuW(hmenu, MF_STRING, 6, PCWSTR(close_lbl.as_ptr()));
                    }

                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let cmd = TrackPopupMenu(
                        hmenu,
                        TPM_RETURNCMD | TPM_RIGHTBUTTON,
                        pt.x,
                        pt.y,
                        0,
                        hwnd_main,
                        None,
                    )
                    .0 as usize;
                    let _ = DestroyMenu(hmenu);

                    match cmd {
                        1 => toggle_fullscreen_outside_borrow(hwnd_main),
                        2 => handle_command(hwnd_main, ID_LIVE_MAXIMIZE, 0),
                        3 => handle_command(hwnd_main, ID_LIVE_TOGGLE_HD, 0),
                        4 => handle_command(hwnd_main, ID_LIVE_SNAP, 0),
                        5 => handle_command(hwnd_main, ID_LIVE_REC, 0),
                        6 => handle_command(hwnd_main, ID_LIVE_CLOSE_TILE, 0),
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let mut needs_retry = false;
            GDI_CACHE.with(|cache_cell| {
                let Ok(mut cache) = cache_cell.try_borrow_mut() else {
                    needs_retry = true;
                    return;
                };
                let GdiPaintCache {
                    ref mut brushes,
                    ref mut grid_bb,
                    ref mut last_grid_layout_key,
                    ..
                } = *cache;
                brushes.ensure();
                let (mem_dc, bmp_ok, recreated) = grid_bb.ensure(hdc, w, h);
                if !bmp_ok {
                    return;
                }

                let painted = with_app(|app| {
                    let (rows, cols) = if app.maximized_slot.is_some() {
                        (1, 1)
                    } else {
                        app.grid_layout.dims()
                    };
                    let show_fs_hint = app.is_fullscreen
                        && app
                            .fullscreen_entered_at
                            .map(|t| t.elapsed() < Duration::from_secs(4))
                            .unwrap_or(false);
                    let show_fs_exit_btn = app.is_fs_exit_btn_visible();
                    let fs_hover = app.fs_hover_exit_btn;
                    let layout_key = (
                        rows,
                        cols,
                        app.maximized_slot,
                        app.is_fullscreen,
                        show_fs_hint,
                        show_fs_exit_btn,
                        fs_hover,
                    );
                    let force_full = recreated
                        || *last_grid_layout_key != layout_key
                        || show_fs_hint
                        || show_fs_exit_btn;
                    *last_grid_layout_key = layout_key;

                    if force_full {
                        FillRect(mem_dc, &rc, brushes.grid_bg);
                    }
                    SetBkMode(mem_dc, TRANSPARENT);

                    let dense = rows * cols > 16;
                    let weak_hw =
                        app.low_cpu.load(Ordering::Relaxed) || app.hw_max_cameras < 16;
                    let fast_scale = if weak_hw {
                        rows * cols >= 2
                    } else {
                        rows * cols >= 16
                    };
                    let old_font = SelectObject(mem_dc, app.font_small);
                    let gap = dp(if dense { 2 } else { 4 });
                    let hud_h = dp(if dense { 18 } else { 22 });
                    let cell_w = ((w - gap * (cols as i32 - 1)) / cols as i32).max(20);
                    let cell_h = ((h - gap * (rows as i32 - 1)) / rows as i32).max(20);

                    for r in 0..rows {
                        for c in 0..cols {
                            let slot_idx = app.maximized_slot.unwrap_or(r * cols + c);
                            let x = c as i32 * (cell_w + gap);
                            let y = r as i32 * (cell_h + gap);
                            let cell_rect = RECT {
                                left: x,
                                top: y,
                                right: x + cell_w,
                                bottom: y + cell_h,
                            };
                            let cell_tuple = (
                                cell_rect.left,
                                cell_rect.top,
                                cell_rect.right,
                                cell_rect.bottom,
                            );

                            let is_selected = app.selected_slot == slot_idx;
                            let mut is_motion = false;
                            let slot = &mut app.slots[slot_idx];

                            if let Some(ref cam) = slot.cam_item {
                                if let Some(ds) = app.device_states.get(&cam.device_id) {
                                    if let Some(ch) = ds.channels.iter().find(|ch| {
                                        format!("{}:{}", cam.device_id, ch.guid) == cam.key
                                    }) {
                                        if ch.motion_status == MotionStatus::Alarming {
                                            is_motion = true;
                                        }
                                    }
                                }
                            }

                            let video_rect = RECT {
                                left: cell_rect.left + 2,
                                top: cell_rect.top + hud_h,
                                right: cell_rect.right - 2,
                                bottom: cell_rect.bottom - 2,
                            };

                            if let Some(ref worker) = slot.worker {
                                // Feed current tile display dimensions to decoder for adaptive 1/2 or 1/4 NV12 downscaling
                                if rows == 1 && cols == 1 {
                                    worker.set_target_view_size(0, 0);
                                } else {
                                    worker.set_target_view_size(
                                        (video_rect.right - video_rect.left).max(1) as u32,
                                        (video_rect.bottom - video_rect.top).max(1) as u32,
                                    );
                                }

                                let mut status = StreamStatus::Stopped;
                                let mut codec = camera_app::rtsp::VideoCodec::H264;
                                let mut fps = 0.0f32;
                                let mut kbps = 0u32;
                                let mut fw = 0u32;
                                let mut fh = 0u32;
                                let mut is_rec = false;
                                let mut toast_msg: Option<String> = None;

                                if let Ok(shared) = worker.shared.lock() {
                                    status = shared.status.clone();
                                    codec = shared.codec;
                                    fps = shared.metrics.fps;
                                    kbps = shared.metrics.bitrate_kbps;
                                    fw = shared.metrics.width;
                                    fh = shared.metrics.height;
                                    is_rec = shared.is_recording;
                                    if let Some((ref m, ts)) = shared.last_message {
                                        if ts.elapsed() < Duration::from_secs(4) {
                                            toast_msg = Some(m.clone());
                                        }
                                    }
                                    if shared.frame_seq != slot.cached_seq {
                                        if let Some(ref f) = shared.latest_frame {
                                            slot.cached_frame = Some(Arc::clone(f));
                                            slot.cached_seq = shared.frame_seq;
                                        }
                                    }
                                }

                                let status_text = if slot.cached_frame.is_some() {
                                    String::new()
                                } else {
                                    match &status {
                                        StreamStatus::Connecting => {
                                            format!("Đang kết nối {}...", worker.cam_name)
                                        }
                                        StreamStatus::Reconnecting => {
                                            format!("Đang kết nối lại {}...", worker.cam_name)
                                        }
                                        StreamStatus::Error(e) => format!("Lỗi: {e}"),
                                        StreamStatus::Streaming => "Đang chờ hình...".to_string(),
                                        StreamStatus::Stopped => "Đã dừng".to_string(),
                                    }
                                };

                                let cur_meta = TilePaintMeta {
                                    cell_rect: cell_tuple,
                                    has_worker: true,
                                    has_frame: slot.cached_frame.is_some(),
                                    frame_seq: slot.cached_seq,
                                    is_selected,
                                    is_motion,
                                    is_rec,
                                    is_main: worker.is_main_stream,
                                    codec,
                                    fps_tenths: (fps * 10.0) as u32,
                                    kbps,
                                    fw,
                                    fh,
                                    status_text: status_text.clone(),
                                    toast_msg: toast_msg.clone(),
                                    cam_name: worker.cam_name.clone(),
                                };

                                if !force_full && slot.painted_meta.as_ref() == Some(&cur_meta) {
                                    continue;
                                }

                                FillRect(mem_dc, &cell_rect, brushes.tile_bg);

                                if let Some(ref frame) = slot.cached_frame {
                                    blit_bgra_aspect(mem_dc, frame, video_rect, fast_scale);
                                } else {
                                    SetTextColor(
                                        mem_dc,
                                        if matches!(status, StreamStatus::Error(_)) {
                                            COL_RED
                                        } else {
                                            COL_TEXT_MUTED
                                        },
                                    );
                                    let mut tw = wide(&status_text);
                                    let mut tr = video_rect;
                                    DrawTextW(
                                        mem_dc,
                                        &mut tw,
                                        &mut tr,
                                        DT_CENTER | DT_VCENTER | DT_WORDBREAK | DT_NOPREFIX,
                                    );
                                }

                                // Top HUD bar
                                let hud_rect = RECT {
                                    left: cell_rect.left + 1,
                                    top: cell_rect.top + 1,
                                    right: cell_rect.right - 1,
                                    bottom: cell_rect.top + hud_h,
                                };
                                FillRect(mem_dc, &hud_rect, brushes.hud_bg);
                                let base_tag = if worker.is_main_stream { "HD" } else { "SD" };
                                let tag = if codec == camera_app::rtsp::VideoCodec::H265 {
                                    if dense {
                                        format!("{base_tag}/265")
                                    } else {
                                        format!("{base_tag} • H.265")
                                    }
                                } else {
                                    base_tag.to_string()
                                };
                                let hud_text = if fw > 0 {
                                    if dense {
                                        format!(
                                            " {} [{}] {:.0}fps{}",
                                            worker.cam_name,
                                            tag,
                                            fps,
                                            if is_rec { " ●REC" } else { "" }
                                        )
                                    } else {
                                        format!(
                                            " {}  [{}]  {}×{}  {:.1}fps  {}kbps{}",
                                            worker.cam_name,
                                            tag,
                                            fw,
                                            fh,
                                            fps,
                                            kbps,
                                            if is_rec { "  ●REC" } else { "" }
                                        )
                                    }
                                } else {
                                    format!(" {} [{}]", worker.cam_name, tag)
                                };
                                SetTextColor(
                                    mem_dc,
                                    if is_rec {
                                        COL_RED
                                    } else if is_motion {
                                        COL_AMBER
                                    } else {
                                        COL_TEXT_LIGHT
                                    },
                                );
                                let mut hw = wide(&hud_text);
                                let mut hr = hud_rect;
                                DrawTextW(
                                    mem_dc,
                                    &mut hw,
                                    &mut hr,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                                );

                                if let Some(m) = toast_msg {
                                    let mr = RECT {
                                        left: cell_rect.left + dp(6),
                                        top: cell_rect.bottom - dp(24),
                                        right: cell_rect.right - dp(6),
                                        bottom: cell_rect.bottom - dp(4),
                                    };
                                    FillRect(mem_dc, &mr, brushes.hud_bg);
                                    SetTextColor(mem_dc, COL_GREEN);
                                    let mut mw = wide(&m);
                                    let mut mrr = mr;
                                    DrawTextW(
                                        mem_dc,
                                        &mut mw,
                                        &mut mrr,
                                        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                                    );
                                }

                                let pen_br = if is_selected {
                                    brushes.sel_cyan
                                } else if is_motion {
                                    brushes.motion_amber
                                } else {
                                    brushes.border
                                };
                                FrameRect(mem_dc, &cell_rect, pen_br);
                                if is_selected || is_motion {
                                    let inner_b = RECT {
                                        left: cell_rect.left + 1,
                                        top: cell_rect.top + 1,
                                        right: cell_rect.right - 1,
                                        bottom: cell_rect.bottom - 1,
                                    };
                                    FrameRect(mem_dc, &inner_b, pen_br);
                                }
                                slot.painted_meta = Some(cur_meta);
                            } else {
                                let cur_meta = TilePaintMeta {
                                    cell_rect: cell_tuple,
                                    has_worker: false,
                                    has_frame: false,
                                    frame_seq: 0,
                                    is_selected,
                                    is_motion: false,
                                    is_rec: false,
                                    is_main: false,
                                    codec: camera_app::rtsp::VideoCodec::H264,
                                    fps_tenths: 0,
                                    kbps: 0,
                                    fw: 0,
                                    fh: 0,
                                    status_text: String::new(),
                                    toast_msg: None,
                                    cam_name: String::new(),
                                };
                                if !force_full && slot.painted_meta.as_ref() == Some(&cur_meta) {
                                    continue;
                                }

                                FillRect(mem_dc, &cell_rect, brushes.tile_bg);
                                SetTextColor(mem_dc, rgb(71, 85, 105));
                                let mut tw =
                                    wide(&format!("Ô {} — Chọn camera bên trái", slot_idx + 1));
                                let mut tr = cell_rect;
                                DrawTextW(
                                    mem_dc,
                                    &mut tw,
                                    &mut tr,
                                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );

                                let pen_br = if is_selected {
                                    brushes.sel_cyan
                                } else {
                                    brushes.border
                                };
                                FrameRect(mem_dc, &cell_rect, pen_br);
                                if is_selected {
                                    let inner_b = RECT {
                                        left: cell_rect.left + 1,
                                        top: cell_rect.top + 1,
                                        right: cell_rect.right - 1,
                                        bottom: cell_rect.bottom - 1,
                                    };
                                    FrameRect(mem_dc, &inner_b, pen_br);
                                }
                                slot.painted_meta = Some(cur_meta);
                            }
                        }
                    }

                    if show_fs_exit_btn {
                        let btn_rc = fullscreen_exit_btn_rect(w);
                        let bg_br = if fs_hover {
                            brushes.cursor_red
                        } else {
                            brushes.hud_bg
                        };
                        let border_br = if fs_hover {
                            brushes.border
                        } else {
                            brushes.sel_cyan
                        };
                        FillRect(mem_dc, &btn_rc, bg_br);
                        FrameRect(mem_dc, &btn_rc, border_br);
                        let inner_rc = RECT {
                            left: btn_rc.left + 1,
                            top: btn_rc.top + 1,
                            right: btn_rc.right - 1,
                            bottom: btn_rc.bottom - 1,
                        };
                        FrameRect(mem_dc, &inner_rc, border_br);
                        let prev_btn_font = SelectObject(mem_dc, app.font_bold);
                        SetTextColor(mem_dc, COL_TEXT_LIGHT);
                        let mut bw = wide("✕  Thoát toàn màn hình");
                        let mut brr = btn_rc;
                        DrawTextW(
                            mem_dc,
                            &mut bw,
                            &mut brr,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        SelectObject(mem_dc, prev_btn_font);
                    }

                    if show_fs_hint {
                        let hint_w = dp(580).min(w - dp(24)).max(dp(200));
                        let hx = (w - hint_w) / 2;
                        let hr = RECT {
                            left: hx,
                            top: h - dp(42),
                            right: hx + hint_w,
                            bottom: h - dp(12),
                        };
                        FillRect(mem_dc, &hr, brushes.hud_bg);
                        FrameRect(mem_dc, &hr, brushes.border);
                        SetTextColor(mem_dc, COL_TEXT_LIGHT);
                        let mut hw = wide(
                            "Di chuột lên trên hoặc Chuột phải để Thoát toàn màn hình • Phím tắt: F11 / ESC • Nhấp đúp ô: Phóng to",
                        );
                        let mut hrr = hr;
                        DrawTextW(
                            mem_dc,
                            &mut hw,
                            &mut hrr,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                    }

                    SelectObject(mem_dc, old_font);
                })
                .is_some();

                if painted {
                    grid_bb.has_valid_image = true;
                } else {
                    needs_retry = true;
                }
                if grid_bb.has_valid_image {
                    let bx = ps.rcPaint.left.max(0);
                    let by = ps.rcPaint.top.max(0);
                    let bw = (ps.rcPaint.right.min(w) - bx).max(0);
                    let bh = (ps.rcPaint.bottom.min(h) - by).max(0);
                    if bw > 0 && bh > 0 {
                        let _ = BitBlt(hdc, bx, by, bw, bh, mem_dc, bx, by, SRCCOPY);
                    }
                }
            });

            let _ = EndPaint(hwnd, &ps);
            if needs_retry {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let mut needs_retry = false;
            GDI_CACHE.with(|cache_cell| {
                let Ok(mut cache) = cache_cell.try_borrow_mut() else {
                    needs_retry = true;
                    return;
                };
                let GdiPaintCache {
                    ref mut brushes,
                    ref mut preview_bb,
                    ..
                } = *cache;
                brushes.ensure();
                let (mem_dc, bmp_ok, _) = preview_bb.ensure(hdc, w, h);
                if !bmp_ok {
                    return;
                }
                FillRect(mem_dc, &rc, brushes.tile_bg);
                FrameRect(mem_dc, &rc, brushes.border);
                SetBkMode(mem_dc, TRANSPARENT);

                let painted = with_app(|app| {
                    let inner = RECT {
                        left: 4,
                        top: 4,
                        right: w - 4,
                        bottom: h - 4,
                    };
                    if let Some(ref f) = app.preview_frame {
                        blit_bgra_aspect(mem_dc, f, inner, false);
                    } else {
                        let old_font = SelectObject(mem_dc, app.font_normal);
                        SetTextColor(mem_dc, COL_TEXT_MUTED);
                        let mut tw = wide(
                            "Chọn file PNG để xem trước\nhoặc nhấn 'Mở file' để phát MP4",
                        );
                        let mut tr = inner;
                        DrawTextW(
                            mem_dc,
                            &mut tw,
                            &mut tr,
                            DT_CENTER | DT_VCENTER | DT_WORDBREAK,
                        );
                        SelectObject(mem_dc, old_font);
                    }
                })
                .is_some();

                if painted {
                    preview_bb.has_valid_image = true;
                } else {
                    needs_retry = true;
                }
                if preview_bb.has_valid_image {
                    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                }
            });

            let _ = EndPaint(hwnd, &ps);
            if needs_retry {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize = POINT { x: dp(820), y: dp(540) };
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED_WPARAM {
                with_app(|app| {
                    if app.minimized_since.is_none() {
                        app.minimized_since = Some(Instant::now());
                    }
                });
            } else {
                with_app(|app| {
                    app.minimized_since = None;
                    if app.suspended_by_minimize {
                        app.suspended_by_minimize = false;
                        app.resume_visible_paused_slots();
                        app.set_status("Đã khôi phục luồng camera sau khi mở lại cửa sổ.");
                    }
                    app.refresh_auto_grid_measurement(false);
                    app.layout_controls();
                });
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as isize);
            let ctrl_raw = lparam.0;
            let (is_brand, brush_raw) = THEME
                .get()
                .map(|t| (ctrl_raw == t.lbl_brand, t.brush_bg))
                .unwrap_or((false, 0));
            SetBkColor(hdc, COL_BG_DARK);
            SetTextColor(hdc, if is_brand { COL_CYAN } else { COL_TEXT_LIGHT });
            LRESULT(brush_raw)
        }
        WM_KEYDOWN => LRESULT(0),
        WM_APP_BG_EVENT => {
            let popups = with_app(|app| app.process_bg_events()).unwrap_or_default();
            for m in popups {
                msg_box(hwnd, "Lỗi", &m, MB_ICONERROR);
            }
            LRESULT(0)
        }
        WM_APP_FRAME_READY => {
            with_app(|app| {
                app.repaint_pending = true;
            });
            LRESULT(0)
        }
        WM_APP_PB_FRAME_READY => {
            with_app(|app| {
                app.pb_repaint_pending = true;
            });
            LRESULT(0)
        }
        WM_APP_PROMPT_LOGINS => {
            let need_login: Vec<NvrDeviceConfig> = with_app(|app| {
                app.config
                    .devices
                    .iter()
                    .filter(|d| d.enabled && d.password.is_empty())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
            for dev in need_login {
                open_login_prompt_dialog(hwnd, dev);
            }
            with_app(|app| {
                let mut skipped_any = false;
                for dev in &app.config.devices {
                    if dev.enabled && dev.password.is_empty() {
                        app.device_errors.insert(
                            dev.id.clone(),
                            "Đã bỏ qua đăng nhập — nhấn Làm mới (F5) để đăng nhập lại".to_string(),
                        );
                        skipped_any = true;
                    }
                }
                if skipped_any {
                    app.update_top_status();
                    app.refresh_devices_table();
                }
                app.initial_login_prompts_done = true;
                app.try_apply_pending_restore();
            });
            LRESULT(0)
        }
        WM_TIMER => {
            let tid = wparam.0;
            if tid == TIMER_POLL_STATUS {
                with_app(|app| app.poll_statuses());
            } else if tid == TIMER_IDLE_CHECK {
                with_app(|app| {
                    if let Some(since) = app.minimized_since {
                        if !app.suspended_by_minimize && since.elapsed() >= Duration::from_secs(60)
                        {
                            for slot in &mut app.slots {
                                let keep_rec = slot
                                    .worker
                                    .as_ref()
                                    .map(|w| w.is_recording())
                                    .unwrap_or(false);
                                if slot.worker.is_some() && !keep_rec {
                                    slot.pause_worker();
                                }
                            }
                            let pb_keep_rec = app
                                .pb_worker
                                .as_ref()
                                .map(|w| w.is_recording())
                                .unwrap_or(false);
                            if app.pb_worker.is_some() && !pb_keep_rec {
                                app.stop_playback();
                            }
                            app.suspended_by_minimize = true;
                            camera_app::http_keepalive::close_all_pooled_connections();
                            app.refresh_live_camera_list();
                            app.update_rec_button_label();
                            app.set_status(
                                "Đã tạm ngắt luồng RTSP khi thu nhỏ > 60s để nhường tải đầu ghi.",
                            );
                        }
                    } else if !app.suspended_by_minimize {
                        let now = Instant::now();
                        let retry_devs: Vec<NvrDeviceConfig> = app
                            .config
                            .devices
                            .iter()
                            .filter(|d| {
                                d.enabled
                                    && !d.password.is_empty()
                                    && !app.device_states.contains_key(&d.id)
                                    && !app.device_syncing.get(&d.id).copied().unwrap_or(false)
                                    && app
                                        .device_sync_retry_at
                                        .get(&d.id)
                                        .map(|&t| now >= t)
                                        .unwrap_or(false)
                            })
                            .cloned()
                            .collect();
                        for dev in retry_devs {
                            app.sync_device(dev);
                        }
                    }
                });
            } else if tid == TIMER_REPAINT_THROTTLE {
                with_app(|app| {
                    app.tick_status_bar_countdown();
                    let mut fs_hint_expired = false;
                    if app.is_fullscreen {
                        if let Some(entered) = app.fullscreen_entered_at {
                            if entered.elapsed() >= Duration::from_secs(4) {
                                app.fullscreen_entered_at = None;
                                fs_hint_expired = true;
                            }
                        }
                        if let Some(active_at) = app.fs_mouse_active_at {
                            if active_at.elapsed() >= Duration::from_millis(3500) {
                                app.fs_mouse_active_at = None;
                                if !app.is_fs_exit_btn_visible() {
                                    fs_hint_expired = true;
                                }
                            }
                        }
                    }
                    let need_paint =
                        (app.repaint_pending && app.active_tab == ActiveTab::LiveView) || fs_hint_expired;
                    if need_paint {
                        app.repaint_pending = false;
                        if !app.is_fullscreen {
                            app.update_rec_button_label();
                        }
                        if fs_hint_expired {
                            let _ = InvalidateRect(app.controls.grid_canvas, None, false);
                        } else {
                            app.invalidate_dirty_grid_tiles();
                        }
                    }
                    if app.pb_repaint_pending && app.active_tab == ActiveTab::Playback {
                        app.pb_repaint_pending = false;
                        app.update_pb_buttons();
                        let _ = InvalidateRect(app.controls.pb_canvas, None, false);
                        let _ = InvalidateRect(app.controls.pb_timeline, None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            let nm = &*(lparam.0 as *const NMHDR);
            let id = nm.idFrom;
            let code = nm.code;
            if id == ID_LIVE_LIST && (code == NM_CLICK || code == NM_DBLCLK) {
                with_app(|app| {
                    if let Some(row) = lv_selected_index(app.controls.lv_cameras) {
                        if let Some(cam) = app.displayed_cameras.get(row).cloned() {
                            app.assign_camera_to_selected_slot(cam);
                        }
                    }
                });
            } else if id == ID_MGR_DEV_LIST && code == NM_CLICK {
                with_app(|app| {
                    if let Some(row) = lv_selected_index(app.controls.lv_devices) {
                        if let Some(DeviceRowKind::Nvr(dev_id)) = app.device_rows.get(row) {
                            app.selected_device_id = Some(dev_id.clone());
                            app.refresh_channels_table();
                        }
                    }
                });
            } else if id == ID_PB_SEG_LIST && (code == NM_CLICK || code == NM_DBLCLK) {
                with_app(|app| {
                    if let Some(row) = lv_selected_index(app.controls.lv_pb_segs) {
                        if let Some(seg) = app.pb_segments.get(row).cloned() {
                            if let Some((ls, le, lt)) = app.last_pb_click {
                                if ls == seg.start_sec
                                    && le == seg.end_sec
                                    && lt.elapsed() < Duration::from_millis(600)
                                    && app.pb_worker.is_some()
                                {
                                    return;
                                }
                            }
                            app.last_pb_click =
                                Some((seg.start_sec, seg.end_sec, Instant::now()));
                            app.start_playback_at(seg.start_sec, seg.end_sec);
                        }
                    }
                });
            } else if id == ID_MEDIA_LIST && (code == NM_CLICK || code == NM_DBLCLK) {
                with_app(|app| {
                    if let Some(row) = lv_selected_index(app.controls.lv_media) {
                        if let Some(entry) = app.media_entries.get(row).cloned() {
                            if !entry.is_video {
                                match load_png_as_bgra(&entry.path) {
                                    Ok(frame) => {
                                        app.preview_frame = Some(frame);
                                        let _ = InvalidateRect(
                                            app.controls.media_preview,
                                            None,
                                            false,
                                        );
                                    }
                                    Err(e) => app.set_status(&e),
                                }
                            } else if code == NM_DBLCLK {
                                open_in_windows(&entry.path);
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
            handle_command(hwnd, id, notif);
            LRESULT(0)
        }
        WM_CLOSE => {
            let rec_cnt = with_app(|app| {
                let live_rec = app.slots.iter().filter(|s| s.is_recording()).count();
                let pb_rec = app
                    .pb_worker
                    .as_ref()
                    .map(|w| usize::from(w.is_recording()))
                    .unwrap_or(0);
                live_rec + pb_rec
            })
            .unwrap_or(0);
            if rec_cnt > 0
                && msg_box(
                    hwnd,
                    "Xác nhận thoát ứng dụng",
                    &format!(
                        "Hiện đang ghi hình MP4 trên {rec_cnt} luồng.\r\nBạn có chắc chắn muốn đóng ứng dụng và dừng ghi hình không?"
                    ),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) != IDYES
            {
                return LRESULT(0);
            }
            with_app(|app| app.save_view_session());
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        0x0011 /* WM_QUERYENDSESSION */ => LRESULT(1),
        0x0016 /* WM_ENDSESSION */ => {
            if wparam.0 != 0 {
                with_app(|app| {
                    if !app.session_saved_on_close {
                        app.save_view_session();
                    }
                    app.shutdown_all_sessions();
                });
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            with_app(|app| {
                if !app.session_saved_on_close {
                    app.save_view_session();
                }
                app.shutdown_all_sessions();
            });
            GDI_CACHE.with(|c| {
                if let Ok(mut cache) = c.try_borrow_mut() {
                    cache.release_all();
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_command(hwnd_main: HWND, id: usize, notif: u32) {
    match id {
        ID_TAB_LIVE => {
            with_app(|app| app.switch_tab(ActiveTab::LiveView));
        }
        ID_TAB_PLAYBACK => {
            with_app(|app| app.switch_tab(ActiveTab::Playback));
        }
        ID_TAB_MGR => {
            with_app(|app| app.switch_tab(ActiveTab::CameraManager));
        }
        ID_TAB_SYS => {
            with_app(|app| app.switch_tab(ActiveTab::SystemInfo));
        }
        ID_TAB_MEDIA => {
            with_app(|app| app.switch_tab(ActiveTab::MediaLibrary));
        }
        ID_BTN_REFRESH => {
            with_app(|app| {
                app.sync_all_devices();
                app.set_status("Đang đồng bộ lại đầu ghi...");
            });
        }
        ID_BTN_FULLSCREEN => {
            toggle_fullscreen_outside_borrow(hwnd_main);
        }
        ID_BTN_ABOUT => {
            open_about_help_dialog(hwnd_main);
        }
        ID_LIVE_SEARCH if notif == EN_CHANGE => {
            with_app(|app| app.refresh_live_camera_list());
        }
        ID_LIVE_DEVICE_COMBO if notif == CBN_SELCHANGE => {
            with_app(|app| {
                let sel = SendMessageW(
                    app.controls.cmb_device_filter,
                    CB_GETCURSEL,
                    WPARAM(0),
                    LPARAM(0),
                )
                .0;
                app.live_device_filter = if sel >= 0 {
                    app.device_filter_options
                        .get(sel as usize)
                        .cloned()
                        .flatten()
                } else {
                    None
                };
                app.refresh_live_camera_list();
            });
        }
        ID_LIVE_STREAM_COMBO if notif == CBN_SELCHANGE => {
            with_app(|app| {
                let sel = SendMessageW(app.controls.cmb_stream, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                app.stream_profile = match sel {
                    0 => StreamProfile::Auto,
                    1 => StreamProfile::Sub,
                    2 => StreamProfile::Main,
                    _ => StreamProfile::Auto,
                };
                app.apply_stream_profile_to_active();
            });
        }
        ID_LIVE_LOW_CPU => {
            with_app(|app| {
                let checked =
                    SendMessageW(app.controls.chk_low_cpu, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                        == BST_CHECKED as isize;
                app.low_cpu.store(checked, Ordering::Relaxed);
                for s in &mut app.slots {
                    s.painted_meta = None;
                    if let Some(ref w) = s.worker {
                        w.set_low_cpu(checked);
                    }
                    if app.stream_profile == StreamProfile::Auto {
                        s.override_main = None;
                    }
                }
                if app.stream_profile == StreamProfile::Auto {
                    app.apply_stream_profile_to_active();
                }
                let _ = InvalidateRect(app.controls.grid_canvas, None, false);
                app.set_status(if checked {
                    "Đã bật chế độ tiết kiệm CPU (giới hạn 10 fps hiển thị, scale nhanh, ưu tiên SD)."
                } else {
                    "Đã tắt chế độ tiết kiệm CPU (mở lại làm mịn hình & Auto HD cho lưới 2×2 trên máy khá)."
                });
            });
        }
        ID_LIVE_AUTO_START => {
            let err_msg = with_app(|app| {
                let checked =
                    SendMessageW(app.controls.chk_auto_start, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                        == BST_CHECKED as isize;
                match camera_app::autostart::set_autostart_enabled(checked) {
                    Ok(()) => {
                        app.config.auto_start_on_boot = checked;
                        let _ = app.config.save();
                        app.set_status(if checked {
                            "Đã bật tự động mở ứng dụng và phát camera khi khởi động Windows."
                        } else {
                            "Đã tắt tự động mở ứng dụng khi khởi động Windows."
                        });
                        None
                    }
                    Err(err) => {
                        SendMessageW(
                            app.controls.chk_auto_start,
                            BM_SETCHECK,
                            WPARAM(if checked { BST_UNCHECKED } else { BST_CHECKED }),
                            LPARAM(0),
                        );
                        app.set_status(&err);
                        Some(err)
                    }
                }
            })
            .flatten();
            if let Some(err) = err_msg {
                msg_box(
                    hwnd_main,
                    "Lỗi cấu hình khởi động cùng Windows",
                    &err,
                    MB_ICONERROR,
                );
            }
        }
        ID_LIVE_LAYOUT_1 => {
            with_app(|app| app.set_layout(GridLayout::OneByOne));
        }
        ID_LIVE_LAYOUT_4 => {
            with_app(|app| app.set_layout(GridLayout::TwoByTwo));
        }
        ID_LIVE_LAYOUT_9 => {
            with_app(|app| app.set_layout(GridLayout::ThreeByThree));
        }
        ID_LIVE_LAYOUT_16 => {
            with_app(|app| app.set_layout(GridLayout::FourByFour));
        }
        ID_LIVE_LAYOUT_AUTO => {
            let (mon_rc, _) = get_monitor_metrics(hwnd_main);
            let mon_w = mon_rc.right - mon_rc.left;
            let mon_h = mon_rc.bottom - mon_rc.top;
            let ((rows, cols), hw, _, _) = compute_auto_screen_hw_grid(hwnd_main);
            let (is_fs, cur_cw, cur_ch) = with_app(|app| {
                let mut rc = RECT::default();
                let _ = GetClientRect(app.controls.grid_canvas, &mut rc);
                (app.is_fullscreen, rc.right - rc.left, rc.bottom - rc.top)
            })
            .unwrap_or((false, 800, 600));

            let (cur_tw, cur_th) = tile_size_for_grid(cur_cw, cur_ch, rows, cols);
            if !is_fs && (cur_tw < RECOMMENDED_MIN_TILE_W || cur_th < RECOMMENDED_MIN_TILE_H) {
                ShowWindow(hwnd_main, SW_MAXIMIZE);
            }
            with_app(|app| {
                app.auto_measured_grid = (rows, cols);
                app.hw_max_cameras = hw.max_cameras;
                set_hwnd_text(app.controls.btn_layout_auto, &format!("{cols}×{rows}"));
                if hw.max_cameras <= 9 {
                    app.low_cpu.store(true, Ordering::Relaxed);
                    SendMessageW(
                        app.controls.chk_low_cpu,
                        BM_SETCHECK,
                        WPARAM(BST_CHECKED),
                        LPARAM(0),
                    );
                    for s in &app.slots {
                        if let Some(ref w) = s.worker {
                            w.set_low_cpu(true);
                        }
                    }
                }
                app.set_layout(GridLayout::from_dims(rows, cols));
                app.layout_controls();
                let mut rc = RECT::default();
                let _ = GetClientRect(app.controls.grid_canvas, &mut rc);
                let (tw, th) = tile_size_for_grid(rc.right - rc.left, rc.bottom - rc.top, rows, cols);
                let count = rows * cols;
                app.set_status(&format!(
                    "Màn hình {mon_w}×{mon_h} • CPU {} nhân • RAM trống {:.1}/{:.1} GB (tối đa {} cam) → Lưới {cols}×{rows} ({count} ô, ~{tw}×{th} px/ô).",
                    hw.cpu_cores,
                    hw.avail_ram_mb as f64 / 1024.0,
                    hw.total_ram_mb as f64 / 1024.0,
                    hw.max_cameras
                ));
            });
        }
        ID_LIVE_PLAY_GRID => {
            with_app(|app| {
                app.maximized_slot = None;
                let n = app.grid_layout.count();
                app.play_first_n_cameras(n);
            });
        }
        ID_LIVE_STOP_ALL => {
            let rec_cnt = with_app(|app| app.slots.iter().filter(|s| s.is_recording()).count())
                .unwrap_or(0);
            if rec_cnt > 0
                && msg_box(
                    hwnd_main,
                    "Xác nhận dừng tất cả",
                    &format!(
                        "Hiện có {rec_cnt} camera đang ghi hình MP4!\r\nBạn có chắc chắn muốn dừng tất cả camera và kết thúc ghi hình không?"
                    ),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) != IDYES
            {
                return;
            }
            with_app(|app| app.stop_all_streams());
        }
        ID_LIVE_SNAP => {
            with_app(|app| {
                let idx = app.active_slot_idx();
                if let Some(w) = app.slots.get(idx).and_then(|s| s.worker.as_ref()) {
                    w.request_snapshot();
                    app.set_status("Đang chụp ảnh...");
                }
            });
        }
        ID_LIVE_REC => {
            with_app(|app| {
                let idx = app.active_slot_idx();
                if let Some(w) = app.slots.get(idx).and_then(|s| s.worker.as_ref()) {
                    let on = w.toggle_recording();
                    app.set_status(if on { "Bắt đầu ghi hình MP4..." } else { "Đang lưu file MP4..." });
                    app.update_rec_button_label();
                }
            });
        }
        ID_LIVE_TOGGLE_HD => {
            with_app(|app| {
                let idx = app.active_slot_idx();
                if let Some(cur_main) = app
                    .slots
                    .get(idx)
                    .and_then(|s| s.worker.as_ref())
                    .map(|w| w.is_main_stream)
                {
                    app.switch_slot_stream(idx, !cur_main);
                }
            });
        }
        ID_LIVE_MAXIMIZE => {
            with_app(|app| {
                let idx = app.active_slot_idx();
                app.toggle_maximize_slot(idx);
            });
        }
        ID_LIVE_CLOSE_TILE => {
            let rec_info = with_app(|app| {
                let idx = app.active_slot_idx();
                let slot = app.slots.get(idx)?;
                if slot.is_recording() {
                    let name = slot
                        .cam_item
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| format!("Ô {}", idx + 1));
                    Some(name)
                } else {
                    None
                }
            })
            .flatten();
            if let Some(cam_name) = rec_info {
                if msg_box(
                    hwnd_main,
                    "Xác nhận đóng ô đang ghi hình",
                    &format!(
                        "Camera '{}' đang ghi hình MP4.\r\nBạn có chắc chắn muốn đóng ô này và dừng ghi hình không?",
                        cam_name
                    ),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                ) != IDYES
                {
                    return;
                }
            }
            with_app(|app| {
                let idx = app.active_slot_idx();
                if app.maximized_slot.is_some() {
                    app.maximized_slot = None;
                    if let Some(prev) = app.prev_layout_before_max.take() {
                        app.grid_layout = prev;
                    }
                }
                if let Some(s) = app.slots.get_mut(idx) {
                    s.clear();
                }
                app.clear_restore_slot(idx);
                app.initial_saved_slot_keys.clear();
                app.initial_saved_maximized = None;
                app.refresh_live_camera_list();
                app.update_rec_button_label();
                let _ = InvalidateRect(app.controls.grid_canvas, None, false);
            });
        }
        ID_MGR_ADD_NVR => {
            open_nvr_dialog(hwnd_main, None);
        }
        ID_MGR_ADD_CUSTOM => {
            open_custom_cam_dialog(hwnd_main, None);
        }
        ID_MGR_EDIT_DEV => {
            let sel = with_app(|app| {
                let row = lv_selected_index(app.controls.lv_devices)?;
                match app.device_rows.get(row)? {
                    DeviceRowKind::Nvr(id) => app
                        .config
                        .devices
                        .iter()
                        .find(|d| d.id == *id)
                        .cloned()
                        .map(EditTarget::Nvr),
                    DeviceRowKind::Custom(id) => app
                        .config
                        .custom_cameras
                        .iter()
                        .find(|c| c.id == *id)
                        .cloned()
                        .map(EditTarget::Custom),
                }
            })
            .flatten();
            match sel {
                Some(EditTarget::Nvr(dev)) => open_nvr_dialog(hwnd_main, Some(dev)),
                Some(EditTarget::Custom(cam)) => open_custom_cam_dialog(hwnd_main, Some(cam)),
                None => {
                    with_app(|app| {
                        app.set_status("Vui lòng chọn một thiết bị trong danh sách để sửa.");
                    });
                }
            }
        }
        ID_MGR_DEL_DEV => {
            let target = with_app(|app| {
                let Some(row) = lv_selected_index(app.controls.lv_devices) else {
                    app.set_status("Vui lòng chọn một thiết bị trong danh sách để xóa.");
                    return None;
                };
                match app.device_rows.get(row)? {
                    DeviceRowKind::Nvr(id) => {
                        let dev = app.config.devices.iter().find(|d| d.id == *id)?;
                        let prompt = format!(
                            "Bạn có chắc chắn muốn XÓA đầu ghi '{}' ({}:{}) khỏi danh sách quản lí?\r\nCác luồng camera đang xem từ đầu ghi này sẽ bị ngắt kết nối.",
                            dev.name, dev.host, dev.http_port
                        );
                        Some((DeviceRowKind::Nvr(id.clone()), prompt))
                    }
                    DeviceRowKind::Custom(id) => {
                        let cam = app.config.custom_cameras.iter().find(|c| c.id == *id)?;
                        let prompt = format!(
                            "Bạn có chắc chắn muốn XÓA camera RTSP '{}' ({}) khỏi danh sách quản lí?",
                            cam.name, cam.rtsp_main_url
                        );
                        Some((DeviceRowKind::Custom(id.clone()), prompt))
                    }
                }
            })
            .flatten();
            let Some((kind, prompt)) = target else { return };
            if msg_box(
                hwnd_main,
                "Xác nhận xóa thiết bị",
                &prompt,
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDYES
            {
                return;
            }
            with_app(|app| {
                match kind {
                    DeviceRowKind::Nvr(id) => {
                        for slot in &mut app.slots {
                            if slot
                                .cam_item
                                .as_ref()
                                .map(|c| c.device_id.as_str())
                                == Some(id.as_str())
                            {
                                slot.clear();
                            }
                        }
                        if app
                            .selected_pb_device()
                            .map(|d| d.id == id)
                            .unwrap_or(false)
                        {
                            app.stop_playback();
                        }
                        app.config.devices.retain(|d| d.id != id);
                        app.device_states.remove(&id);
                        app.device_protocols.remove(&id);
                        app.device_errors.remove(&id);
                        app.device_poll_failures.remove(&id);
                        app.device_poll_backoff_until.remove(&id);
                        if app.selected_device_id.as_deref() == Some(id.as_str()) {
                            app.selected_device_id =
                                app.config.devices.first().map(|d| d.id.clone());
                        }
                    }
                    DeviceRowKind::Custom(id) => {
                        let key = format!("custom:{id}");
                        for slot in &mut app.slots {
                            if slot.cam_item.as_ref().map(|c| c.key.as_str()) == Some(key.as_str())
                            {
                                slot.clear();
                            }
                        }
                        app.config.custom_cameras.retain(|c| c.id != id);
                    }
                }
                let _ = app.config.save();
                app.refresh_devices_table();
                app.refresh_channels_table();
                app.refresh_device_filter_combo();
                app.refresh_playback_combos();
                app.refresh_live_camera_list();
                app.update_top_status();
                app.update_rec_button_label();
                let _ = InvalidateRect(app.controls.grid_canvas, None, false);
            });
        }
        ID_MGR_SYNC_DEV => {
            let need_prompt = with_app(|app| {
                let row = lv_selected_index(app.controls.lv_devices)?;
                if let Some(DeviceRowKind::Nvr(id)) = app.device_rows.get(row) {
                    let dev = app.config.devices.iter().find(|d| d.id == *id)?.clone();
                    if dev.password.is_empty() {
                        return Some(dev);
                    }
                    app.sync_device(dev);
                    app.set_status("Đang đồng bộ đầu ghi...");
                }
                None
            })
            .flatten();
            if let Some(dev) = need_prompt {
                open_login_prompt_dialog(hwnd_main, dev);
            }
        }
        ID_MGR_VIEW_CHL => {
            with_app(|app| {
                if let Some(row) = lv_selected_index(app.controls.lv_channels) {
                    if let Some((dev, ch)) = app.displayed_channels.get(row).cloned() {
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
                        app.switch_tab(ActiveTab::LiveView);
                        app.assign_camera_to_selected_slot(item);
                    }
                }
            });
        }
        ID_MGR_RENAME_OSD => {
            let pair = with_app(|app| {
                let row = lv_selected_index(app.controls.lv_channels)?;
                app.displayed_channels.get(row).cloned()
            })
            .flatten();
            if let Some((dev, ch)) = pair {
                open_rename_osd_dialog(hwnd_main, dev, ch);
            } else {
                with_app(|app| {
                    app.set_status("Vui lòng chọn một kênh camera trong danh sách trước.");
                });
            }
        }
        ID_MGR_COPY_RTSP => {
            with_app(|app| {
                if let Some(row) = lv_selected_index(app.controls.lv_channels) {
                    if let Some((dev, ch)) = app.displayed_channels.get(row) {
                        let url_auth = ch.rtsp_main_url.replace(
                            "rtsp://",
                            &format!("rtsp://{}:{}@", dev.username, dev.password),
                        );
                        copy_text_to_clipboard(hwnd_main, &url_auth);
                        app.set_status(&format!("Đã copy link RTSP: {}", ch.name));
                    }
                }
            });
        }
        ID_MGR_ADD_IP => {
            let dev = with_app(|app| {
                let id = app.selected_device_id.as_deref()?;
                app.config.devices.iter().find(|d| d.id == id).cloned()
            })
            .flatten();
            if let Some(dev) = dev {
                open_add_ip_dialog(hwnd_main, dev);
            }
        }
        ID_MGR_DEL_IP => {
            let pair = with_app(|app| {
                let Some(row) = lv_selected_index(app.controls.lv_channels) else {
                    app.set_status("Vui lòng chọn một kênh Camera IP trong danh sách để xóa.");
                    return None;
                };
                app.displayed_channels.get(row).cloned()
            })
            .flatten();
            let Some((dev, ch)) = pair else { return };
            if ch.chl_type != ChannelType::Ip {
                msg_box(
                    hwnd_main,
                    "Thông báo",
                    "Chỉ có thể xóa kênh Camera IP. Kênh Analog gắn liền với đầu ghi.",
                    MB_ICONINFORMATION,
                );
                return;
            }
            if msg_box(
                hwnd_main,
                "Xác nhận xóa kênh IP trên đầu ghi",
                &format!(
                    "CẢNH BÁO: Bạn sắp XÓA kênh Camera IP '{}' (CH{:02}) trực tiếp khỏi đầu ghi '{}' ({})!\r\nThao tác này sẽ gỡ kênh khỏi đầu ghi đối với TẤT CẢ người dùng đang dùng chung.\r\n\r\nBạn có chắc chắn muốn xóa kênh IP này không?",
                    ch.name, ch.channel_num, dev.name, dev.host
                ),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDYES
            {
                return;
            }
            with_app(|app| {
                let key = format!("{}:{}", dev.id, ch.guid);
                for slot in &mut app.slots {
                    if slot.cam_item.as_ref().map(|c| c.key.as_str()) == Some(key.as_str()) {
                        slot.clear();
                    }
                }
                let resolved = app.device_protocols.get(&dev.id).copied();
                let tx = app.bg_tx.clone();
                let hwnd_raw = app.hwnd_main.0;
                thread::spawn(move || {
                    let res = nvr::delete_ip_camera(&dev, resolved, &ch.guid, &ch.name);
                    let ev = match res {
                        Ok(()) => BgEvent::ActionFinished {
                            message: format!("Đã xóa kênh IP '{}'", ch.name),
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
                    let _ = PostMessageW(HWND(hwnd_raw), WM_APP_BG_EVENT, WPARAM(0), LPARAM(0));
                });
            });
        }
        ID_MEDIA_OPEN => {
            with_app(|app| {
                if let Some(row) = lv_selected_index(app.controls.lv_media) {
                    if let Some(entry) = app.media_entries.get(row) {
                        open_in_windows(&entry.path);
                    }
                }
            });
        }
        ID_MEDIA_DIR_SNAP => {
            with_app(|app| {
                let _ = fs::create_dir_all(&app.config.snapshots_dir);
                open_in_windows(Path::new(&app.config.snapshots_dir));
            });
        }
        ID_MEDIA_DIR_REC => {
            with_app(|app| {
                let _ = fs::create_dir_all(&app.config.recordings_dir);
                open_in_windows(Path::new(&app.config.recordings_dir));
            });
        }
        ID_MEDIA_DELETE => {
            let entry_opt = with_app(|app| {
                let Some(row) = lv_selected_index(app.controls.lv_media) else {
                    app.set_status("Vui lòng chọn một file ảnh hoặc video để xóa.");
                    return None;
                };
                app.media_entries.get(row).cloned()
            })
            .flatten();
            let Some(entry) = entry_opt else { return };
            if msg_box(
                hwnd_main,
                "Xác nhận xóa file",
                &format!(
                    "Bạn có chắc chắn muốn xóa vĩnh viễn {} '{}' ({})?",
                    if entry.is_video {
                        "video MP4"
                    } else {
                        "ảnh chụp PNG"
                    },
                    entry.name,
                    format_size(entry.size_bytes)
                ),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) != IDYES
            {
                return;
            }
            with_app(|app| {
                let _ = fs::remove_file(&entry.path);
                app.preview_frame = None;
                app.refresh_media_library();
                let _ = InvalidateRect(app.controls.media_preview, None, false);
            });
        }
        ID_MEDIA_RELOAD => {
            with_app(|app| app.refresh_media_library());
        }
        ID_PB_DEVICE if notif == CBN_SELCHANGE => {
            with_app(|app| {
                app.stop_playback();
                app.pb_current_sec = None;
                app.refresh_pb_channel_combo();
                app.pb_segments.clear();
                app.pb_note = None;
                lv_clear(app.controls.lv_pb_segs);
                let _ = InvalidateRect(app.controls.pb_canvas, None, false);
                let _ = InvalidateRect(app.controls.pb_timeline, None, false);
            });
        }
        ID_PB_CHANNEL if notif == CBN_SELCHANGE => {
            with_app(|app| {
                app.stop_playback();
                app.pb_current_sec = None;
                app.pb_segments.clear();
                app.pb_note = None;
                lv_clear(app.controls.lv_pb_segs);
                let _ = InvalidateRect(app.controls.pb_canvas, None, false);
                let _ = InvalidateRect(app.controls.pb_timeline, None, false);
            });
        }
        ID_PB_PREV_DAY => {
            with_app(|app| app.shift_playback_date(-1));
        }
        ID_PB_NEXT_DAY => {
            with_app(|app| app.shift_playback_date(1));
        }
        ID_PB_SEARCH => {
            with_app(|app| app.trigger_playback_search());
        }
        ID_PB_OPEN_WEB => {
            with_app(|app| {
                if let Some(dev) = app.selected_pb_device() {
                    open_in_windows(Path::new(&dev.web_url));
                }
            });
        }
        ID_PB_PLAY_PAUSE => {
            with_app(|app| {
                if let Some(ref w) = app.pb_worker {
                    let paused = w.toggle_pause();
                    app.set_status(if paused { "Đã tạm dừng xem lại." } else { "Đang tiếp tục xem lại..." });
                    app.update_pb_buttons();
                } else if let Some(row) = lv_selected_index(app.controls.lv_pb_segs) {
                    if let Some(seg) = app.pb_segments.get(row).cloned() {
                        app.start_playback_at(seg.start_sec, seg.end_sec);
                    }
                } else if let Some(seg) = app.pb_segments.first().cloned() {
                    app.start_playback_at(seg.start_sec, seg.end_sec);
                }
            });
        }
        ID_PB_STOP => {
            with_app(|app| app.stop_playback());
        }
        ID_PB_BACK_30 => {
            with_app(|app| app.seek_playback_relative(-30));
        }
        ID_PB_FWD_30 => {
            with_app(|app| app.seek_playback_relative(30));
        }
        ID_PB_SPEED if notif == CBN_SELCHANGE => {
            with_app(|app| {
                let sel = SendMessageW(app.controls.cmb_pb_speed, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                app.pb_speed = match sel {
                    0 => 0.5,
                    2 => 2.0,
                    3 => 4.0,
                    _ => 1.0,
                };
                if app.pb_worker.is_some() {
                    app.seek_playback_relative(0);
                }
            });
        }
        ID_PB_SNAP => {
            with_app(|app| {
                if let Some(ref w) = app.pb_worker {
                    w.request_snapshot();
                    app.set_status("Đang chụp ảnh xem lại...");
                }
            });
        }
        ID_PB_REC => {
            with_app(|app| {
                if let Some(ref w) = app.pb_worker {
                    let on = w.toggle_recording();
                    app.set_status(if on {
                        "Đang cắt lưu đoạn MP4..."
                    } else {
                        "Đang hoàn tất lưu file MP4..."
                    });
                    app.update_pb_buttons();
                }
            });
        }
        _ => {}
    }
}

enum EditTarget {
    Nvr(NvrDeviceConfig),
    Custom(CustomCameraConfig),
}

unsafe fn toggle_fullscreen_outside_borrow(hwnd_main: HWND) {
    let Some((new_style, r, is_fs, btn_fs)) = with_app(|app| app.prepare_toggle_fullscreen()) else {
        return;
    };
    SetWindowLongW(hwnd_main, GWL_STYLE, new_style);
    let _ = SetWindowPos(
        hwnd_main,
        HWND_TOP,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        SWP_FRAMECHANGED | SWP_NOZORDER,
    );
    with_app(|app| {
        app.apply_fullscreen_chrome();
        app.layout_controls();
        let _ = InvalidateRect(app.controls.grid_canvas, None, false);
    });
    set_hwnd_text(
        btn_fs,
        if is_fs {
            "Thu nhỏ (F11)"
        } else {
            "Toàn màn hình (F11)"
        },
    );
    if is_fs {
        let _ = SetFocus(hwnd_main);
    }
}

unsafe fn msg_box(
    parent: HWND,
    title: &str,
    msg: &str,
    flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE,
) -> windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_RESULT {
    let t = wide(title);
    let m = wide(msg);
    MessageBoxW(parent, PCWSTR(m.as_ptr()), PCWSTR(t.as_ptr()), flags)
}

unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
    if OpenClipboard(hwnd).is_err() {
        return;
    }
    let _ = EmptyClipboard();
    let utf16 = wide(text);
    let byte_len = utf16.len() * 2;
    if let Ok(hmem) = GlobalAlloc(GHND, byte_len) {
        let ptr = GlobalLock(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            let _ = GlobalUnlock(hmem);
            let _ = SetClipboardData(13 /* CF_UNICODETEXT */, windows::Win32::Foundation::HANDLE(hmem.0 as isize));
        }
    }
    let _ = CloseClipboard();
}

// =========================================================================
// Reusable Modal Dialog Framework
// =========================================================================

const ID_DLG_OK: usize = 2001;
const ID_DLG_CANCEL: usize = 2002;
const ID_DLG_TEST: usize = 2003;
const ID_DLG_OPEN_APP_DIR: usize = 2005;
const ID_DLG_OPEN_CFG: usize = 2006;
const ID_DLG_MAIN_URL: usize = 2007;
const ID_DLG_SUGGEST_SUB: usize = 2008;

enum DialogKind {
    AboutHelp {
        app_dir: PathBuf,
        cfg_path: PathBuf,
    },
    Nvr {
        editing_id: Option<String>,
        edt_name: HWND,
        edt_url: HWND,
        cmb_protocol: HWND,
        edt_rtsp: HWND,
        edt_user: HWND,
        edt_pass: HWND,
        chk_remember: HWND,
        lbl_msg: HWND,
    },
    CustomCam {
        editing_id: Option<String>,
        edt_name: HWND,
        edt_main: HWND,
        edt_sub: HWND,
        last_auto_sub: String,
        edt_user: HWND,
        edt_pass: HWND,
        edt_group: HWND,
        chk_remember: HWND,
        lbl_msg: HWND,
    },
    LoginPrompt {
        dev_id: String,
        edt_user: HWND,
        edt_pass: HWND,
        chk_remember: HWND,
    },
    RenameOsd {
        dev: NvrDeviceConfig,
        guid: String,
        osd: ChannelOsdConfig,
        edt_name: HWND,
        chk_show_name: HWND,
        chk_show_time: HWND,
        lbl_msg: HWND,
    },
    AddIp {
        dev: NvrDeviceConfig,
        edt_name: HWND,
        edt_ip: HWND,
        edt_port: HWND,
        cmb_proto: HWND,
        edt_user: HWND,
        edt_pass: HWND,
    },
}

struct ModalCtx {
    done: bool,
    kind: DialogKind,
}

unsafe fn create_modal_shell(parent: HWND, title: &str, width: i32, height: i32) -> (HWND, HINSTANCE, HFONT, HFONT) {
    let t_handles = THEME.get().expect("THEME initialized");
    let hinst = HINSTANCE(t_handles.hinst);
    let font = HFONT(t_handles.font_normal);
    let font_bold = HFONT(t_handles.font_bold);
    let cls = wide("RustCamModalDlg");
    let t = wide(title);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: dp(width),
        bottom: dp(height),
    };
    let style = WS_CAPTION | WS_SYSMENU | WS_VISIBLE;
    let _ = AdjustWindowRectEx(&mut rc, style, false, WS_EX_DLGMODALFRAME);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let mut prc = RECT::default();
    let _ = GetWindowRect(parent, &mut prc);
    let x = prc.left + ((prc.right - prc.left) - w) / 2;
    let y = prc.top + ((prc.bottom - prc.top) - h) / 2;

    let dlg = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        PCWSTR(cls.as_ptr()),
        PCWSTR(t.as_ptr()),
        style,
        x.max(20),
        y.max(20),
        w,
        h,
        parent,
        None,
        hinst,
        None,
    );
    (dlg, hinst, font, font_bold)
}

unsafe fn run_modal_loop(parent: HWND, dlg: HWND, ctx: Box<ModalCtx>) {
    let ptr = Box::into_raw(ctx);
    set_user_data(dlg, ptr as isize);
    let _ = EnableWindow(parent, false);
    ShowWindow(dlg, SW_SHOW);
    let _ = SetFocus(dlg);

    let mut msg = MSG::default();
    while !(*ptr).done && GetMessageW(&mut msg, None, 0, 0).into() {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    let _ = EnableWindow(parent, true);
    let _ = DestroyWindow(dlg);
    let _ = SetFocus(parent);
    drop(Box::from_raw(ptr));
}

unsafe fn dlg_row_edit(
    dlg: HWND,
    hinst: HINSTANCE,
    font: HFONT,
    label: &str,
    value: &str,
    y: i32,
    extra_style: u32,
) -> HWND {
    let lbl = mk_lbl(dlg, hinst, label, font);
    mv(lbl, 16, y + 4, 130, 20);
    let edt = mk_ctrl(
        dlg,
        hinst,
        "EDIT",
        value,
        ES_AUTOHSCROLL as u32 | WS_TABSTOP.0 | extra_style,
        WS_EX_CLIENTEDGE.0,
        0,
        font,
    );
    mv(edt, 150, y, 280, 24);
    edt
}

fn protocol_to_combo_idx(proto: DeviceProtocol) -> usize {
    match proto {
        DeviceProtocol::Auto => 0,
        DeviceProtocol::HikvisionIsapi => 1,
        DeviceProtocol::DahuaCgi => 2,
        DeviceProtocol::TvtNvms9000 => 3,
        DeviceProtocol::Onvif => 4,
    }
}

fn protocol_from_combo_idx(idx: isize) -> DeviceProtocol {
    match idx {
        1 => DeviceProtocol::HikvisionIsapi,
        2 => DeviceProtocol::DahuaCgi,
        3 => DeviceProtocol::TvtNvms9000,
        4 => DeviceProtocol::Onvif,
        _ => DeviceProtocol::Auto,
    }
}

unsafe fn open_about_help_dialog(parent: HWND) {
    let (mon_rc, _) = get_monitor_metrics(parent);
    let mon_w = mon_rc.right - mon_rc.left;
    let mon_h = mon_rc.bottom - mon_rc.top;
    let ((opt_r, opt_c), hw, _, _) = compute_auto_screen_hw_grid(parent);
    let (dev_cnt, custom_cnt, total_ch, snap_dir_name, rec_dir_name) = with_app(|app| {
        let total_ch: usize = app.device_states.values().map(|s| s.channels.len()).sum();
        (
            app.config.devices.len(),
            app.config.custom_cameras.len(),
            total_ch,
            app.config.snapshots_dir.clone(),
            app.config.recordings_dir.clone(),
        )
    })
    .unwrap_or((0, 0, 0, "snapshots".to_string(), "recordings".to_string()));

    let app_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    let cfg_path_raw = AppConfig::config_path();
    let cfg_path = if cfg_path_raw.is_absolute() {
        cfg_path_raw
    } else {
        app_dir.join(cfg_path_raw)
    };
    let snap_path = {
        let p = PathBuf::from(&snap_dir_name);
        if p.is_absolute() { p } else { app_dir.join(p) }
    };
    let rec_path = {
        let p = PathBuf::from(&rec_dir_name);
        if p.is_absolute() { p } else { app_dir.join(p) }
    };
    let crash_path = app_dir.join("camera_app_crash.log");

    let (dlg, hinst, font, font_bold) =
        create_modal_shell(parent, "Thông tin & Hướng dẫn Sử dụng — RustCam VMS", 560, 446);

    let lbl_hdr = mk_lbl(
        dlg,
        hinst,
        &format!(
            "RustCam VMS v{} — Hệ thống Xem & Quản Lí Camera Đa Hãng",
            env!("CARGO_PKG_VERSION")
        ),
        font_bold,
    );
    mv(lbl_hdr, 16, 12, 528, 22);

    let lbl_sub = mk_lbl(
        dlg,
        hinst,
        "Bản độc lập Native Win32 (32-bit x86) • Tương thích Windows 7 SP1 → Windows 11 • Không cần cài đặt",
        font,
    );
    mv(lbl_sub, 16, 34, 528, 20);

    let info_text = format!(
        "[1] GIỚI THIỆU & CHUẨN THIẾT BỊ HỖ TRỢ\r\n\
         • Hikvision / HiLook / Epcom (ISAPI): Live, OSD, HDD, Xem lại Timeline 24h.\r\n\
         • Dahua / KBVision / Amcrest (CGI): Live, OSD, HDD, Xem lại.\r\n\
         • TVT / SuperLive (NVMS-9000 XML): Live, OSD, HDD, tra ngày có bản ghi.\r\n\
         • ONVIF Quốc tế (Profile S/G): tự gom luồng Chính/Phụ, hỗ trợ NAT.\r\n\
         • Camera IP RTSP rời: hỗ trợ luồng H.264 & H.265/HEVC (Basic/Digest, tự gợi ý Sub-stream).\r\n\
         • Ghi hình MP4 trực tiếp (H.264 avc1 & H.265 hvc1, hỗ trợ file > 4 GB) & chụp ảnh PNG.\r\n\
         • Bảo mật: mật khẩu mã hóa ChaCha20-HMAC-SHA256 di động (enc1:..., copy được đa máy).\r\n\
         • Nhẹ tải dùng chung: mặc định Sub-stream ở lưới nhiều ô, tự đóng luồng khuất,\r\n\
           cache Digest, giãn chu kỳ hỏi trạng thái 35s và tạm ngắt sau 60s thu nhỏ.\r\n\
         \r\n\
         [2] HƯỚNG DẪN SỬ DỤNG NHANH\r\n\
         • Xem trực tiếp: chọn đầu ghi/nhóm hoặc tìm tên camera; bấm lưới 1×1..4×4 hoặc lưới\r\n\
           tối ưu tự đo. Mặc định Tự động (Auto) dùng HD cho 1×1 và 2×2 (máy khá), tự hạ về SD trên máy yếu / bật Tiết kiệm CPU hoặc lưới ≥ 3×3.\r\n\
         • Xem lại: chọn đầu ghi, kênh, ngày (YYYY-MM-DD) → Tìm bản ghi → bấm đoạn ghi hoặc\r\n\
           nhấp trực tiếp trên thanh Timeline 24h để phát/tua, chụp ảnh hoặc lưu đoạn MP4.\r\n\
         • Quản lí Camera: thêm/sửa/xóa đầu ghi & kênh (mọi thao tác ảnh hưởng thiết bị đều\r\n\
           có hộp thoại xác nhận). Khi thoát app tự lưu khung lưới/kênh và khôi phục y hệt.\r\n\
         \r\n\
         [3] PHÍM TẮT & THAO TÁC CHUỘT\r\n\
         • F1: Mở Thông tin & Hướng dẫn sử dụng.\r\n\
         • F5: Đồng bộ / làm mới lại danh sách đầu ghi.\r\n\
         • F11 / ESC: Bật / tắt chế độ Toàn màn hình (chỉ hiển thị lưới camera).\r\n\
         • Chuột ở Toàn màn hình: Di chuột lên trên bấm '✕ Thoát toàn màn hình' hoặc Chuột phải → menu thao tác nhanh.\r\n\
         • Nhấp đúp ô camera: Phóng to 1 kênh (Full HD) / Thu nhỏ về lưới cũ.\r\n\
         • Nhấp thanh Timeline 24h: Tua nhanh tới thời điểm cần xem lại.\r\n\
         \r\n\
         [4] CHẨN ĐOÁN MÁY HIỆN TẠI & ĐƯỜNG DẪN DỮ LIỆU (IT)\r\n\
         • Màn hình: {mon_w}×{mon_h} px  |  Lưới tối ưu tự đo: {opt_c}×{opt_r} ({} ô)\r\n\
         • Phần cứng: {} nhân CPU  |  RAM trống: {:.1}/{:.1} GB (dùng {}%) — {}\r\n\
         • Giới hạn giải mã an toàn trên máy này: tối đa {} camera đồng thời\r\n\
         • Đang quản lí: {dev_cnt} đầu ghi ({total_ch} kênh đã đồng bộ), {custom_cnt} camera RTSP rời\r\n\
         • Thư mục App: {}\r\n\
         • File cấu hình: {}\r\n\
         • Thư mục ảnh chụp (PNG): {}\r\n\
         • Thư mục video (MP4): {}\r\n\
         • File log lỗi (nếu có): {}",
        opt_r * opt_c,
        hw.cpu_cores,
        hw.avail_ram_mb as f64 / 1024.0,
        hw.total_ram_mb as f64 / 1024.0,
        hw.memory_load_pct,
        hw.tier_label_vi,
        hw.max_cameras,
        app_dir.display(),
        cfg_path.display(),
        snap_path.display(),
        rec_path.display(),
        crash_path.display(),
    );

    let edt_info = mk_ctrl(
        dlg,
        hinst,
        "EDIT",
        &info_text,
        ES_MULTILINE as u32 | ES_READONLY as u32 | WS_VSCROLL.0 | WS_TABSTOP.0,
        WS_EX_CLIENTEDGE.0,
        0,
        font,
    );
    mv(edt_info, 16, 58, 528, 328);
    // Clear initial select-all highlight on read-only edit box.
    SendMessageW(edt_info, 0x00B1 /* EM_SETSEL */, WPARAM(0), LPARAM(0));

    let btn_dir = mk_btn(dlg, hinst, "Mở thư mục App", ID_DLG_OPEN_APP_DIR, font);
    mv(btn_dir, 16, 398, 136, 30);
    let btn_cfg = mk_btn(dlg, hinst, "Mở file Cấu hình (IT)", ID_DLG_OPEN_CFG, font);
    mv(btn_cfg, 160, 398, 156, 30);
    let btn_close = mk_btn(dlg, hinst, "Đóng", ID_DLG_CANCEL, font);
    mv(btn_close, 452, 398, 92, 30);

    let _ = SetFocus(btn_close);

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::AboutHelp { app_dir, cfg_path },
        }),
    );
}

unsafe fn open_nvr_dialog(parent: HWND, editing: Option<NvrDeviceConfig>) {
    let title = if editing.is_some() {
        "Sửa Đầu ghi Camera (NVR/DVR)"
    } else {
        "Thêm Đầu ghi Camera (Web Link / IP)"
    };
    let (dlg, hinst, font, _) = create_modal_shell(parent, title, 450, 322);
    let name = editing.as_ref().map(|d| d.name.as_str()).unwrap_or("");
    let url = editing
        .as_ref()
        .map(|d| d.web_url.as_str())
        .unwrap_or("http://192.168.1.100");
    let proto = editing
        .as_ref()
        .map(|d| d.protocol)
        .unwrap_or(DeviceProtocol::Auto);
    let rtsp = editing
        .as_ref()
        .and_then(|d| d.rtsp_port_override.map(|p| p.to_string()))
        .unwrap_or_default();
    let user = editing.as_ref().map(|d| d.username.as_str()).unwrap_or("admin");
    let pass = editing.as_ref().map(|d| d.password.as_str()).unwrap_or("");

    let edt_name = dlg_row_edit(dlg, hinst, font, "Tên hiển thị:", name, 16, 0);
    let edt_url = dlg_row_edit(dlg, hinst, font, "Link Web / IP:", url, 48, 0);

    let lbl_p = mk_lbl(dlg, hinst, "Giao thức:", font);
    mv(lbl_p, 16, 84, 130, 20);
    let cmb_protocol = mk_ctrl(
        dlg,
        hinst,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0,
        0,
        0,
        font,
    );
    mv(cmb_protocol, 150, 80, 280, 150);
    for p in [
        "Tự động nhận diện (Auto)",
        "Hikvision / HiLook (ISAPI)",
        "Dahua / KBVision / Amcrest (CGI)",
        "TVT / SuperLive (NVMS-9000)",
        "ONVIF Quốc tế (Profile S/G)",
    ] {
        let w = wide(p);
        SendMessageW(
            cmb_protocol,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(w.as_ptr() as isize),
        );
    }
    let proto_idx = protocol_to_combo_idx(proto);
    SendMessageW(cmb_protocol, CB_SETCURSEL, WPARAM(proto_idx), LPARAM(0));

    let edt_rtsp = dlg_row_edit(dlg, hinst, font, "Cổng RTSP (tùy chọn):", &rtsp, 112, 0);
    let edt_user = dlg_row_edit(dlg, hinst, font, "Tài khoản:", user, 144, 0);
    let edt_pass = dlg_row_edit(dlg, hinst, font, "Mật khẩu:", pass, 176, ES_PASSWORD as u32);
    let remember_pw = editing.as_ref().map(|d| d.remember_password).unwrap_or(true);
    let chk_remember = mk_ctrl(
        dlg,
        hinst,
        "BUTTON",
        "Ghi nhớ mật khẩu (mã hóa an toàn)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        0,
        0,
        font,
    );
    mv(chk_remember, 150, 208, 280, 22);
    SendMessageW(
        chk_remember,
        BM_SETCHECK,
        WPARAM(if remember_pw { BST_CHECKED } else { BST_UNCHECKED }),
        LPARAM(0),
    );
    let lbl_msg = mk_lbl(dlg, hinst, "", font);
    mv(lbl_msg, 16, 232, 414, 34);

    let btn_test = mk_btn(dlg, hinst, "Kiểm tra kết nối", ID_DLG_TEST, font);
    mv(btn_test, 16, 272, 130, 30);
    let btn_ok = mk_btn(dlg, hinst, "Lưu", ID_DLG_OK, font);
    mv(btn_ok, 250, 272, 86, 30);
    let btn_cancel = mk_btn(dlg, hinst, "Hủy", ID_DLG_CANCEL, font);
    mv(btn_cancel, 344, 272, 86, 30);

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::Nvr {
                editing_id: editing.map(|d| d.id),
                edt_name,
                edt_url,
                cmb_protocol,
                edt_rtsp,
                edt_user,
                edt_pass,
                chk_remember,
                lbl_msg,
            },
        }),
    );
}

unsafe fn open_custom_cam_dialog(parent: HWND, editing: Option<CustomCameraConfig>) {
    let title = if editing.is_some() {
        "Sửa Camera RTSP riêng"
    } else {
        "Thêm Camera RTSP riêng"
    };
    let (dlg, hinst, font, _) = create_modal_shell(parent, title, 450, 324);
    let edt_name = dlg_row_edit(
        dlg, hinst, font, "Tên Camera:",
        editing.as_ref().map(|c| c.name.as_str()).unwrap_or(""), 16, 0,
    );
    let init_main = editing
        .as_ref()
        .map(|c| c.rtsp_main_url.as_str())
        .unwrap_or("rtsp://");
    let init_sub_raw = editing
        .as_ref()
        .map(|c| c.rtsp_sub_url.as_str())
        .unwrap_or("");
    let auto_sub = if init_sub_raw.trim().is_empty() {
        camera_app::rtsp::suggest_sub_stream_url(init_main).unwrap_or_default()
    } else {
        String::new()
    };
    let init_sub = if init_sub_raw.trim().is_empty() {
        auto_sub.as_str()
    } else {
        init_sub_raw
    };

    let lbl_main = mk_lbl(dlg, hinst, "URL RTSP chính:", font);
    mv(lbl_main, 16, 52, 130, 20);
    let edt_main = mk_ctrl(
        dlg,
        hinst,
        "EDIT",
        init_main,
        ES_AUTOHSCROLL as u32 | WS_TABSTOP.0,
        WS_EX_CLIENTEDGE.0,
        ID_DLG_MAIN_URL,
        font,
    );
    mv(edt_main, 150, 48, 280, 24);

    let edt_sub = dlg_row_edit(
        dlg, hinst, font, "URL RTSP phụ:",
        init_sub, 80, 0,
    );
    let edt_user = dlg_row_edit(
        dlg, hinst, font, "Tài khoản:",
        editing.as_ref().map(|c| c.username.as_str()).unwrap_or("admin"), 112, 0,
    );
    let edt_pass = dlg_row_edit(
        dlg, hinst, font, "Mật khẩu:",
        editing.as_ref().map(|c| c.password.as_str()).unwrap_or(""), 144, ES_PASSWORD as u32,
    );
    let edt_group = dlg_row_edit(
        dlg, hinst, font, "Nhóm / Vị trí:",
        editing.as_ref().map(|c| c.group.as_str()).unwrap_or("Camera ngoài"), 176, 0,
    );
    let remember_pw = editing.as_ref().map(|c| c.remember_password).unwrap_or(true);
    let chk_remember = mk_ctrl(
        dlg,
        hinst,
        "BUTTON",
        "Ghi nhớ mật khẩu (mã hóa an toàn)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        0,
        0,
        font,
    );
    mv(chk_remember, 150, 208, 280, 22);
    SendMessageW(
        chk_remember,
        BM_SETCHECK,
        WPARAM(if remember_pw { BST_CHECKED } else { BST_UNCHECKED }),
        LPARAM(0),
    );
    let lbl_msg = mk_lbl(dlg, hinst, "", font);
    mv(lbl_msg, 16, 234, 414, 32);
    let btn_test = mk_btn(dlg, hinst, "Kiểm tra RTSP", ID_DLG_TEST, font);
    mv(btn_test, 16, 272, 108, 30);
    let btn_suggest = mk_btn(dlg, hinst, "Gợi ý Sub", ID_DLG_SUGGEST_SUB, font);
    mv(btn_suggest, 130, 272, 96, 30);
    let btn_ok = mk_btn(dlg, hinst, "Lưu", ID_DLG_OK, font);
    mv(btn_ok, 250, 272, 86, 30);
    let btn_cancel = mk_btn(dlg, hinst, "Hủy", ID_DLG_CANCEL, font);
    mv(btn_cancel, 344, 272, 86, 30);

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::CustomCam {
                editing_id: editing.map(|c| c.id),
                edt_name,
                edt_main,
                edt_sub,
                last_auto_sub: auto_sub,
                edt_user,
                edt_pass,
                edt_group,
                chk_remember,
                lbl_msg,
            },
        }),
    );
}

unsafe fn open_login_prompt_dialog(parent: HWND, dev: NvrDeviceConfig) {
    let (dlg, hinst, font, font_bold) = create_modal_shell(parent, "Đăng nhập Đầu ghi", 430, 198);
    let lbl_hdr = mk_lbl(
        dlg,
        hinst,
        &format!("{} ({})", dev.name, dev.host),
        font_bold,
    );
    mv(lbl_hdr, 16, 14, 398, 22);
    let edt_user = dlg_row_edit(dlg, hinst, font, "Tài khoản:", &dev.username, 44, 0);
    let edt_pass = dlg_row_edit(dlg, hinst, font, "Mật khẩu:", "", 76, ES_PASSWORD as u32);
    mv(edt_user, 130, 44, 280, 24);
    mv(edt_pass, 130, 76, 280, 24);
    let chk_remember = mk_ctrl(
        dlg,
        hinst,
        "BUTTON",
        "Ghi nhớ mật khẩu cho lần sau (mã hóa)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        0,
        0,
        font,
    );
    mv(chk_remember, 130, 108, 284, 22);
    if dev.remember_password {
        SendMessageW(chk_remember, BM_SETCHECK, WPARAM(BST_CHECKED), LPARAM(0));
    }
    let btn_ok = mk_btn(dlg, hinst, "Đăng nhập", ID_DLG_OK, font);
    mv(btn_ok, 224, 148, 96, 30);
    let btn_cancel = mk_btn(dlg, hinst, "Bỏ qua", ID_DLG_CANCEL, font);
    mv(btn_cancel, 326, 148, 84, 30);

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::LoginPrompt {
                dev_id: dev.id,
                edt_user,
                edt_pass,
                chk_remember,
            },
        }),
    );
}

unsafe fn open_rename_osd_dialog(parent: HWND, dev: NvrDeviceConfig, ch: CameraChannel) {
    let (dlg, hinst, font, _) = create_modal_shell(parent, "Đổi tên & Cài đặt OSD Kênh", 450, 196);
    let edt_name = dlg_row_edit(dlg, hinst, font, "Tên kênh mới:", &ch.name, 16, 0);
    let chk_show_name = mk_ctrl(
        dlg, hinst, "BUTTON", "Hiện tên camera trên hình (OSD)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0, 0, 0, font,
    );
    mv(chk_show_name, 150, 52, 280, 22);
    SendMessageW(chk_show_name, BM_SETCHECK, WPARAM(BST_CHECKED), LPARAM(0));

    let chk_show_time = mk_ctrl(
        dlg, hinst, "BUTTON", "Hiện ngày/giờ trên hình (OSD)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0, 0, 0, font,
    );
    mv(chk_show_time, 150, 80, 280, 22);
    SendMessageW(chk_show_time, BM_SETCHECK, WPARAM(BST_CHECKED), LPARAM(0));

    let lbl_msg = mk_lbl(dlg, hinst, "Đang đọc cấu hình OSD từ đầu ghi...", font);
    mv(lbl_msg, 16, 112, 414, 22);

    let btn_ok = mk_btn(dlg, hinst, "Lưu lên đầu ghi", ID_DLG_OK, font);
    mv(btn_ok, 214, 148, 122, 30);
    let btn_cancel = mk_btn(dlg, hinst, "Hủy", ID_DLG_CANCEL, font);
    mv(btn_cancel, 344, 148, 86, 30);

    let dev_c = dev.clone();
    let guid_c = ch.guid.clone();
    let resolved = with_app(|app| app.device_protocols.get(&dev_c.id).copied()).flatten();
    let dlg_raw = dlg.0;
    thread::spawn(move || {
        let res = nvr::get_channel_osd(&dev_c, resolved, &guid_c);
        let boxed = Box::into_raw(Box::new(res));
        let _ = PostMessageW(HWND(dlg_raw), WM_APP_DLG_OSD_LOADED, WPARAM(0), LPARAM(boxed as isize));
    });

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::RenameOsd {
                dev,
                guid: ch.guid.clone(),
                osd: ChannelOsdConfig {
                    guid: ch.guid,
                    name: ch.name,
                    ..Default::default()
                },
                edt_name,
                chk_show_name,
                chk_show_time,
                lbl_msg,
            },
        }),
    );
}

unsafe fn open_add_ip_dialog(parent: HWND, dev: NvrDeviceConfig) {
    let (dlg, hinst, font, _) = create_modal_shell(parent, "Gán thêm Camera IP vào Đầu ghi", 450, 260);
    let edt_name = dlg_row_edit(dlg, hinst, font, "Tên Camera:", "IP Camera", 16, 0);
    let edt_ip = dlg_row_edit(dlg, hinst, font, "Địa chỉ IP:", "192.168.1.", 48, 0);
    let edt_port = dlg_row_edit(dlg, hinst, font, "Cổng (Port):", "80", 80, 0);
    let lbl_p = mk_lbl(dlg, hinst, "Giao thức:", font);
    mv(lbl_p, 16, 116, 130, 20);
    let cmb_proto = mk_ctrl(
        dlg, hinst, "COMBOBOX", "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP.0, 0, 0, font,
    );
    mv(cmb_proto, 150, 112, 280, 120);
    for p in ["ONVIF", "Hikvision", "Dahua", "TVT"] {
        let w = wide(p);
        SendMessageW(cmb_proto, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
    }
    SendMessageW(cmb_proto, CB_SETCURSEL, WPARAM(0), LPARAM(0));

    let edt_user = dlg_row_edit(dlg, hinst, font, "Tài khoản:", "admin", 144, 0);
    let edt_pass = dlg_row_edit(dlg, hinst, font, "Mật khẩu:", "", 176, ES_PASSWORD as u32);
    let btn_ok = mk_btn(dlg, hinst, "Thêm", ID_DLG_OK, font);
    mv(btn_ok, 250, 214, 86, 30);
    let btn_cancel = mk_btn(dlg, hinst, "Hủy", ID_DLG_CANCEL, font);
    mv(btn_cancel, 344, 214, 86, 30);

    run_modal_loop(
        parent,
        dlg,
        Box::new(ModalCtx {
            done: false,
            kind: DialogKind::AddIp {
                dev,
                edt_name,
                edt_ip,
                edt_port,
                cmb_proto,
                edt_user,
                edt_pass,
            },
        }),
    );
}

unsafe extern "system" fn modal_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = get_user_data(hwnd) as *mut ModalCtx;
    match msg {
        WM_CREATE => LRESULT(0),
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as isize);
            let brush_raw = THEME.get().map(|t| t.brush_panel).unwrap_or(0);
            SetBkColor(hdc, COL_BG_PANEL);
            SetTextColor(hdc, COL_TEXT_LIGHT);
            LRESULT(brush_raw)
        }
        WM_APP_DLG_TEST_RESULT => {
            let res = Box::from_raw(lparam.0 as *mut Result<String, String>);
            if !ptr.is_null() {
                let lbl_opt = match &(*ptr).kind {
                    DialogKind::Nvr { lbl_msg, .. } => Some(*lbl_msg),
                    DialogKind::CustomCam { lbl_msg, .. } => Some(*lbl_msg),
                    _ => None,
                };
                if let Some(lbl_msg) = lbl_opt {
                    match *res {
                        Ok(m) => set_hwnd_text(lbl_msg, &m),
                        Err(e) => set_hwnd_text(
                            lbl_msg,
                            &format!("Chưa kết nối được: {e} (vẫn có thể Lưu để tự kết nối khi có mạng)"),
                        ),
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_DLG_OSD_LOADED => {
            let res = Box::from_raw(lparam.0 as *mut Result<ChannelOsdConfig, String>);
            if !ptr.is_null() {
                if let DialogKind::RenameOsd {
                    osd,
                    chk_show_name,
                    chk_show_time,
                    lbl_msg,
                    ..
                } = &mut (*ptr).kind
                {
                    match *res {
                        Ok(loaded) => {
                            SendMessageW(
                                *chk_show_name,
                                BM_SETCHECK,
                                WPARAM(if loaded.display_name { BST_CHECKED } else { BST_UNCHECKED }),
                                LPARAM(0),
                            );
                            SendMessageW(
                                *chk_show_time,
                                BM_SETCHECK,
                                WPARAM(if loaded.display_time { BST_CHECKED } else { BST_UNCHECKED }),
                                LPARAM(0),
                            );
                            *osd = loaded;
                            set_hwnd_text(*lbl_msg, "Đã tải OSD.");
                        }
                        Err(e) => set_hwnd_text(*lbl_msg, &format!("Không đọc được OSD: {e}")),
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if !ptr.is_null() {
                (*ptr).done = true;
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            if ptr.is_null() {
                return LRESULT(0);
            }
            let id = (wparam.0 & 0xFFFF) as usize;
            let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == ID_DLG_MAIN_URL && notif == EN_CHANGE {
                if let DialogKind::CustomCam {
                    edt_main,
                    edt_sub,
                    last_auto_sub,
                    ..
                } = &mut (*ptr).kind
                {
                    let main_txt = get_hwnd_text(*edt_main);
                    let cur_sub = get_hwnd_text(*edt_sub);
                    if cur_sub.trim().is_empty() || cur_sub.trim() == last_auto_sub.as_str() {
                        let next_sub =
                            camera_app::rtsp::suggest_sub_stream_url(&main_txt).unwrap_or_default();
                        if cur_sub != next_sub {
                            set_hwnd_text(*edt_sub, &next_sub);
                        }
                        *last_auto_sub = next_sub;
                    }
                }
                return LRESULT(0);
            }
            if id == ID_DLG_SUGGEST_SUB {
                if let DialogKind::CustomCam {
                    edt_main,
                    edt_sub,
                    last_auto_sub,
                    ..
                } = &mut (*ptr).kind
                {
                    let main_txt = get_hwnd_text(*edt_main);
                    if let Some(suggested) = camera_app::rtsp::suggest_sub_stream_url(&main_txt) {
                        set_hwnd_text(*edt_sub, &suggested);
                        *last_auto_sub = suggested;
                    }
                }
                return LRESULT(0);
            }
            if id == ID_DLG_CANCEL {
                (*ptr).done = true;
            } else if id == ID_DLG_OPEN_APP_DIR {
                if let DialogKind::AboutHelp { app_dir, .. } = &(*ptr).kind {
                    open_in_windows(app_dir);
                }
            } else if id == ID_DLG_OPEN_CFG {
                if let DialogKind::AboutHelp { cfg_path, .. } = &(*ptr).kind {
                    open_in_windows(cfg_path);
                }
            } else if id == ID_DLG_TEST {
                match &(*ptr).kind {
                    DialogKind::Nvr {
                        edt_url,
                        cmb_protocol,
                        edt_rtsp,
                        edt_user,
                        edt_pass,
                        lbl_msg,
                        ..
                    } => {
                        let url = get_hwnd_text(*edt_url);
                        let (host, port) = parse_web_url(&url);
                        let proto_sel =
                            SendMessageW(*cmb_protocol, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        let protocol = protocol_from_combo_idx(proto_sel);
                        let tmp_dev = NvrDeviceConfig {
                            id: "tmp-test".to_string(),
                            name: "Test".to_string(),
                            web_url: url.trim().to_string(),
                            host,
                            http_port: port,
                            rtsp_port_override: get_hwnd_text(*edt_rtsp).trim().parse::<u16>().ok(),
                            username: get_hwnd_text(*edt_user).trim().to_string(),
                            password: get_hwnd_text(*edt_pass),
                            enabled: true,
                            protocol,
                            remember_password: false,
                            max_rtsp_streams: None,
                        };
                        set_hwnd_text(*lbl_msg, "Đang kiểm tra kết nối...");
                        let dlg_raw = hwnd.0;
                        thread::spawn(move || {
                            let res = nvr::fetch_full_state(&tmp_dev).map(|(p, st)| {
                                format!(
                                    "OK! [{}] {} • {} kênh • RTSP {}",
                                    p.label_vi(),
                                    st.info.product_model,
                                    st.channels.len(),
                                    st.info.rtsp_port
                                )
                            });
                            let boxed = Box::into_raw(Box::new(res));
                            let _ = PostMessageW(
                                HWND(dlg_raw),
                                WM_APP_DLG_TEST_RESULT,
                                WPARAM(0),
                                LPARAM(boxed as isize),
                            );
                        });
                    }
                    DialogKind::CustomCam {
                        edt_main,
                        edt_user,
                        edt_pass,
                        lbl_msg,
                        ..
                    } => {
                        let url = get_hwnd_text(*edt_main).trim().to_string();
                        if !url.starts_with("rtsp://") || url.len() <= "rtsp://".len() {
                            set_hwnd_text(*lbl_msg, "URL RTSP không hợp lệ (cần bắt đầu bằng rtsp://)");
                            return LRESULT(0);
                        }
                        let user = get_hwnd_text(*edt_user).trim().to_string();
                        let pass = get_hwnd_text(*edt_pass);
                        set_hwnd_text(*lbl_msg, "Đang kiểm tra kết nối RTSP...");
                        let dlg_raw = hwnd.0;
                        thread::spawn(move || {
                            let cfg = camera_app::rtsp::RtspConfig::live(
                                url,
                                if user.is_empty() { None } else { Some(user) },
                                if pass.is_empty() { None } else { Some(pass) },
                            );
                            let res = camera_app::rtsp::RtspClient::connect(&cfg).map(|mut c| {
                                let codec_lbl = match c.codec {
                                    camera_app::rtsp::VideoCodec::H264 => "H.264",
                                    camera_app::rtsp::VideoCodec::H265 => "H.265/HEVC",
                                };
                                c.teardown();
                                format!("OK! Đã kết nối RTSP ({codec_lbl}).")
                            });
                            let boxed = Box::into_raw(Box::new(res));
                            let _ = PostMessageW(
                                HWND(dlg_raw),
                                WM_APP_DLG_TEST_RESULT,
                                WPARAM(0),
                                LPARAM(boxed as isize),
                            );
                        });
                    }
                    _ => {}
                }
            } else if id == ID_DLG_OK {
                enum PendingDlgOk {
                    Nvr {
                        is_edit: bool,
                        dev: NvrDeviceConfig,
                    },
                    CustomCam {
                        is_edit: bool,
                        cam: CustomCameraConfig,
                    },
                    LoginPrompt {
                        dev_id: String,
                        user: String,
                        pass: String,
                        remember_password: bool,
                    },
                    RenameOsd {
                        dev: NvrDeviceConfig,
                        guid: String,
                        old_name: String,
                        new_name: String,
                        new_osd: ChannelOsdConfig,
                    },
                    AddIp {
                        dev: NvrDeviceConfig,
                        req: AddIpCameraRequest,
                    },
                }

                // Extract owned form data before calling msg_box so no reference into *ptr
                // is held across the nested Win32 message loop.
                let pending = match &(*ptr).kind {
                    DialogKind::AboutHelp { .. } => return LRESULT(0),
                    DialogKind::Nvr {
                        editing_id,
                        edt_name,
                        edt_url,
                        cmb_protocol,
                        edt_rtsp,
                        edt_user,
                        edt_pass,
                        chk_remember,
                        lbl_msg,
                    } => {
                        let url = get_hwnd_text(*edt_url);
                        let (host, http_port) = parse_web_url(&url);
                        if host.is_empty() {
                            set_hwnd_text(*lbl_msg, "Địa chỉ IP / URL không hợp lệ!");
                            return LRESULT(0);
                        }
                        let proto_sel =
                            SendMessageW(*cmb_protocol, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        let protocol = protocol_from_combo_idx(proto_sel);
                        let remember_password =
                            SendMessageW(*chk_remember, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                == BST_CHECKED as isize;
                        let rtsp_port_override = get_hwnd_text(*edt_rtsp).trim().parse::<u16>().ok();
                        let is_edit = editing_id.is_some();
                        let dev_id = editing_id
                            .clone()
                            .unwrap_or_else(|| format!("nvr-{}", chrono::Utc::now().timestamp_millis()));
                        let name_raw = get_hwnd_text(*edt_name);
                        let name = if name_raw.trim().is_empty() {
                            format!("Đầu ghi ({host})")
                        } else {
                            name_raw.trim().to_string()
                        };
                        PendingDlgOk::Nvr {
                            is_edit,
                            dev: NvrDeviceConfig {
                                id: dev_id,
                                name,
                                web_url: url.trim().to_string(),
                                host,
                                http_port,
                                rtsp_port_override,
                                username: get_hwnd_text(*edt_user).trim().to_string(),
                                password: get_hwnd_text(*edt_pass),
                                enabled: true,
                                protocol,
                                remember_password,
                                max_rtsp_streams: None,
                            },
                        }
                    }
                    DialogKind::CustomCam {
                        editing_id,
                        edt_name,
                        edt_main,
                        edt_sub,
                        edt_user,
                        edt_pass,
                        edt_group,
                        chk_remember,
                        ..
                    } => {
                        let is_edit = editing_id.is_some();
                        let cid = editing_id
                            .clone()
                            .unwrap_or_else(|| format!("cam-{}", chrono::Utc::now().timestamp_millis()));
                        let name_raw = get_hwnd_text(*edt_name);
                        let remember_password =
                            SendMessageW(*chk_remember, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                == BST_CHECKED as isize;
                        PendingDlgOk::CustomCam {
                            is_edit,
                            cam: CustomCameraConfig {
                                id: cid,
                                name: if name_raw.trim().is_empty() {
                                    "Camera RTSP".to_string()
                                } else {
                                    name_raw.trim().to_string()
                                },
                                rtsp_main_url: get_hwnd_text(*edt_main).trim().to_string(),
                                rtsp_sub_url: get_hwnd_text(*edt_sub).trim().to_string(),
                                username: get_hwnd_text(*edt_user).trim().to_string(),
                                password: get_hwnd_text(*edt_pass),
                                group: get_hwnd_text(*edt_group).trim().to_string(),
                                notes: String::new(),
                                remember_password,
                            },
                        }
                    }
                    DialogKind::LoginPrompt {
                        dev_id,
                        edt_user,
                        edt_pass,
                        chk_remember,
                    } => PendingDlgOk::LoginPrompt {
                        dev_id: dev_id.clone(),
                        user: get_hwnd_text(*edt_user).trim().to_string(),
                        pass: get_hwnd_text(*edt_pass),
                        remember_password:
                            SendMessageW(*chk_remember, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                == BST_CHECKED as isize,
                    },
                    DialogKind::RenameOsd {
                        dev,
                        guid,
                        osd,
                        edt_name,
                        chk_show_name,
                        chk_show_time,
                        lbl_msg,
                    } => {
                        let new_name = get_hwnd_text(*edt_name).trim().to_string();
                        if new_name.is_empty() {
                            set_hwnd_text(*lbl_msg, "Tên kênh không được để trống!");
                            return LRESULT(0);
                        }
                        let mut new_osd = osd.clone();
                        let old_name = osd.name.clone();
                        new_osd.name = new_name.clone();
                        new_osd.display_name =
                            SendMessageW(*chk_show_name, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                == BST_CHECKED as isize;
                        new_osd.display_time =
                            SendMessageW(*chk_show_time, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                == BST_CHECKED as isize;
                        PendingDlgOk::RenameOsd {
                            dev: dev.clone(),
                            guid: guid.clone(),
                            old_name,
                            new_name,
                            new_osd,
                        }
                    }
                    DialogKind::AddIp {
                        dev,
                        edt_name,
                        edt_ip,
                        edt_port,
                        cmb_proto,
                        edt_user,
                        edt_pass,
                    } => {
                        let proto_sel =
                            SendMessageW(*cmb_proto, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        PendingDlgOk::AddIp {
                            dev: dev.clone(),
                            req: AddIpCameraRequest {
                                name: get_hwnd_text(*edt_name).trim().to_string(),
                                ip: get_hwnd_text(*edt_ip).trim().to_string(),
                                port: get_hwnd_text(*edt_port).trim().parse::<u16>().unwrap_or(80),
                                username: get_hwnd_text(*edt_user).trim().to_string(),
                                password: get_hwnd_text(*edt_pass),
                                manufacturer: match proto_sel {
                                    1 => "Hikvision",
                                    2 => "Dahua",
                                    3 => "TVT",
                                    _ => "ONVIF",
                                }
                                .to_string(),
                            },
                        }
                    }
                };

                match pending {
                    PendingDlgOk::Nvr { is_edit, mut dev } => {
                        let (title, body, flags) = if is_edit {
                            (
                                "Xác nhận sửa Đầu ghi",
                                format!(
                                    "Bạn có chắc chắn muốn lưu thay đổi cấu hình cho đầu ghi '{}' ({}:{})?\r\nỨng dụng sẽ cập nhật và đồng bộ lại đầu ghi này.",
                                    dev.name, dev.host, dev.http_port
                                ),
                                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                            )
                        } else {
                            (
                                "Xác nhận thêm Đầu ghi",
                                format!(
                                    "Bạn có chắc chắn muốn thêm đầu ghi '{}' ({}:{}) vào danh sách quản lí?",
                                    dev.name, dev.host, dev.http_port
                                ),
                                MB_YESNO | MB_ICONQUESTION,
                            )
                        };
                        if msg_box(hwnd, title, &body, flags) != IDYES {
                            return LRESULT(0);
                        }
                        let dev_id = dev.id.clone();
                        with_app(|app| {
                            let conn_changed = if let Some(pos) =
                                app.config.devices.iter().position(|d| d.id == dev_id)
                            {
                                let old = &app.config.devices[pos];
                                let changed = old.host != dev.host
                                    || old.http_port != dev.http_port
                                    || old.rtsp_port_override != dev.rtsp_port_override
                                    || old.username != dev.username
                                    || old.password != dev.password;
                                dev.max_rtsp_streams = old.max_rtsp_streams;
                                app.config.devices[pos] = dev.clone();
                                changed
                            } else {
                                app.config.devices.push(dev.clone());
                                false
                            };
                            if conn_changed {
                                for slot in &mut app.slots {
                                    if !slot.is_recording()
                                        && slot
                                            .cam_item
                                            .as_ref()
                                            .map(|c| c.device_id.as_str())
                                            == Some(dev_id.as_str())
                                    {
                                        slot.clear();
                                    }
                                }
                                if app
                                    .selected_pb_device()
                                    .map(|d| d.id == dev_id)
                                    .unwrap_or(false)
                                {
                                    app.stop_playback();
                                }
                            }
                            app.device_protocols.remove(&dev_id);
                            let _ = app.config.save();
                            app.selected_device_id = Some(dev_id);
                            app.refresh_devices_table();
                            app.refresh_device_filter_combo();
                            app.refresh_live_camera_list();
                            app.sync_device(dev);
                        });
                        (*ptr).done = true;
                    }
                    PendingDlgOk::CustomCam { is_edit, cam } => {
                        if !cam.rtsp_main_url.starts_with("rtsp://")
                            || cam.rtsp_main_url.len() <= "rtsp://".len()
                        {
                            msg_box(
                                hwnd,
                                "Thông báo",
                                "Vui lòng nhập URL RTSP chính hợp lệ (ví dụ: rtsp://192.168.1.100:554/stream1).",
                                MB_ICONWARNING,
                            );
                            return LRESULT(0);
                        }
                        let (title, body, flags) = if is_edit {
                            (
                                "Xác nhận sửa Camera RTSP",
                                format!(
                                    "Bạn có chắc chắn muốn lưu thay đổi cho camera RTSP '{}'?\r\nURL: {}",
                                    cam.name, cam.rtsp_main_url
                                ),
                                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                            )
                        } else {
                            (
                                "Xác nhận thêm Camera RTSP",
                                format!(
                                    "Bạn có chắc chắn muốn thêm camera RTSP '{}' vào danh sách quản lí?\r\nURL: {}",
                                    cam.name, cam.rtsp_main_url
                                ),
                                MB_YESNO | MB_ICONQUESTION,
                            )
                        };
                        if msg_box(hwnd, title, &body, flags) != IDYES {
                            return LRESULT(0);
                        }
                        let cid = cam.id.clone();
                        let key = format!("custom:{cid}");
                        let (sub_url, sub_is_auto_derived) = if cam.rtsp_sub_url.trim().is_empty() {
                            match camera_app::rtsp::suggest_sub_stream_url(&cam.rtsp_main_url) {
                                Some(derived) => (derived, true),
                                None => (cam.rtsp_main_url.clone(), false),
                            }
                        } else {
                            (cam.rtsp_sub_url.clone(), false)
                        };
                        let updated_item = UnifiedCameraItem {
                            key: key.clone(),
                            device_id: "custom".to_string(),
                            name: cam.name.clone(),
                            short_name: cam.name.clone(),
                            sub_label: if cam.group.is_empty() {
                                "RTSP".to_string()
                            } else {
                                cam.group.clone()
                            },
                            rtsp_main_url: cam.rtsp_main_url.clone(),
                            rtsp_sub_url: sub_url,
                            sub_is_auto_derived,
                            username: cam.username.clone(),
                            password: cam.password.clone(),
                            online: true,
                            recording: RecordingStatus::Off,
                            motion: MotionStatus::NoSupport,
                        };
                        with_app(|app| {
                            if let Some(pos) =
                                app.config.custom_cameras.iter().position(|c| c.id == cid)
                            {
                                app.config.custom_cameras[pos] = cam;
                            } else {
                                app.config.custom_cameras.push(cam);
                            }
                            let _ = app.config.save();
                            if is_edit {
                                let restart_indices: Vec<usize> = app
                                    .slots
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(idx, s)| {
                                        if s.worker.is_some()
                                            && !s.is_recording()
                                            && s.cam_item.as_ref().map(|c| c.key.as_str())
                                                == Some(key.as_str())
                                        {
                                            Some(idx)
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                for idx in restart_indices {
                                    app.slots[idx].override_main = None;
                                    app.start_camera_in_slot(idx, updated_item.clone());
                                }
                            }
                            app.refresh_devices_table();
                            app.refresh_device_filter_combo();
                            app.refresh_live_camera_list();
                            app.set_status("Đã lưu camera RTSP.");
                        });
                        (*ptr).done = true;
                    }
                    PendingDlgOk::LoginPrompt {
                        dev_id,
                        user,
                        pass,
                        remember_password,
                    } => {
                        with_app(|app| {
                            if let Some(dev) =
                                app.config.devices.iter_mut().find(|d| d.id == dev_id)
                            {
                                dev.username = user;
                                dev.password = pass;
                                dev.remember_password = remember_password;
                                let cloned = dev.clone();
                                if remember_password {
                                    let _ = app.config.save();
                                }
                                app.refresh_devices_table();
                                app.sync_device(cloned);
                            }
                        });
                        (*ptr).done = true;
                    }
                    PendingDlgOk::RenameOsd {
                        dev,
                        guid,
                        old_name,
                        new_name,
                        new_osd,
                    } => {
                        if msg_box(
                            hwnd,
                            "Xác nhận ghi lên Đầu ghi",
                            &format!(
                                "CẢNH BÁO: Thao tác này sẽ ghi trực tiếp lên đầu ghi '{}' ({}) và ảnh hưởng đến TẤT CẢ người dùng đang dùng chung!\r\n\r\n• Tên kênh: '{}' → '{}'\r\n• Hiện tên trên hình (OSD): {}\r\n• Hiện ngày/giờ trên hình: {}\r\n\r\nBạn có chắc chắn muốn lưu lên đầu ghi không?",
                                dev.name,
                                dev.host,
                                old_name,
                                new_name,
                                if new_osd.display_name { "Bật" } else { "Tắt" },
                                if new_osd.display_time { "Bật" } else { "Tắt" },
                            ),
                            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                        ) != IDYES
                        {
                            return LRESULT(0);
                        }
                        with_app(|app| {
                            let resolved = app.device_protocols.get(&dev.id).copied();
                            let tx = app.bg_tx.clone();
                            let hwnd_raw = app.hwnd_main.0;
                            thread::spawn(move || {
                                let res = nvr::save_channel_name_and_osd(
                                    &dev,
                                    resolved,
                                    &guid,
                                    &new_osd,
                                    &new_name,
                                );
                                let ev = match res {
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
                                let _ = PostMessageW(
                                    HWND(hwnd_raw),
                                    WM_APP_BG_EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            });
                        });
                        (*ptr).done = true;
                    }
                    PendingDlgOk::AddIp { dev, req } => {
                        if req.ip.is_empty() || req.ip.ends_with('.') {
                            msg_box(
                                hwnd,
                                "Thông báo",
                                "Vui lòng nhập địa chỉ IP đầy đủ cho Camera IP (ví dụ: 192.168.1.50).",
                                MB_ICONWARNING,
                            );
                            return LRESULT(0);
                        }
                        if msg_box(
                            hwnd,
                            "Xác nhận gán Camera IP vào Đầu ghi",
                            &format!(
                                "CẢNH BÁO: Thao tác này sẽ gán thêm Camera IP '{}' ({}:{}, {}) trực tiếp vào đầu ghi '{}' ({})!\r\nThay đổi này tác động trực tiếp lên cấu hình đầu ghi dùng chung.\r\n\r\nBạn có chắc chắn muốn thực hiện không?",
                                req.name, req.ip, req.port, req.manufacturer, dev.name, dev.host
                            ),
                            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                        ) != IDYES
                        {
                            return LRESULT(0);
                        }
                        with_app(|app| {
                            let resolved = app.device_protocols.get(&dev.id).copied();
                            let tx = app.bg_tx.clone();
                            let hwnd_raw = app.hwnd_main.0;
                            thread::spawn(move || {
                                let res = nvr::add_ip_camera(&dev, resolved, &req);
                                let ev = match res {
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
                                let _ = PostMessageW(
                                    HWND(hwnd_raw),
                                    WM_APP_BG_EVENT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            });
                        });
                        (*ptr).done = true;
                    }
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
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

fn scan_media_dir(dir: &str, is_video: bool, out: &mut Vec<MediaEntry>) {
    let ext_want = if is_video { "mp4" } else { "png" };
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case(ext_want))
            != Some(true)
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let modified_str = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: chrono::DateTime<chrono::Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_default();
        out.push(MediaEntry {
            name: entry.file_name().to_string_lossy().to_string(),
            path,
            size_bytes: meta.len(),
            modified_str,
            is_video,
        });
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn open_in_windows(path: &Path) {
    let op = wide("open");
    let p = wide(&path.to_string_lossy());
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(p.as_ptr()),
            None,
            None,
            SW_SHOW,
        );
    }
}

// =========================================================================
// Playback ("Xem lại") Helpers & Custom GDI Controls
// =========================================================================

fn format_hms(sec: u32) -> String {
    let s = sec.min(86399);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

impl AppState {
    fn selected_pb_device(&self) -> Option<NvrDeviceConfig> {
        let sel = unsafe {
            SendMessageW(self.controls.cmb_pb_dev, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0
        };
        if sel < 0 {
            return None;
        }
        let dev_id = self.pb_device_ids.get(sel as usize)?;
        self.config.devices.iter().find(|d| d.id == *dev_id).cloned()
    }

    fn selected_pb_channel(&self) -> Option<CameraChannel> {
        let sel = unsafe {
            SendMessageW(self.controls.cmb_pb_chl, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0
        };
        if sel < 0 {
            return None;
        }
        self.pb_channels.get(sel as usize).cloned()
    }

    unsafe fn refresh_playback_combos(&mut self) {
        let prev_dev_id = self.selected_pb_device().map(|d| d.id);
        let cmb_dev = self.controls.cmb_pb_dev;
        SendMessageW(cmb_dev, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        self.pb_device_ids.clear();

        let mut preferred_idx = 0usize;
        for dev in &self.config.devices {
            let idx = self.pb_device_ids.len();
            let proto = self
                .device_protocols
                .get(&dev.id)
                .copied()
                .unwrap_or(dev.protocol);
            if prev_dev_id.is_none()
                && matches!(
                    proto,
                    DeviceProtocol::HikvisionIsapi
                        | DeviceProtocol::DahuaCgi
                        | DeviceProtocol::Onvif
                )
            {
                preferred_idx = idx;
            }
            if prev_dev_id.as_deref() == Some(dev.id.as_str()) {
                preferred_idx = idx;
            }
            let w = wide(&dev.name);
            SendMessageW(cmb_dev, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            self.pb_device_ids.push(dev.id.clone());
        }
        if !self.pb_device_ids.is_empty() {
            SendMessageW(cmb_dev, CB_SETCURSEL, WPARAM(preferred_idx), LPARAM(0));
        }
        self.refresh_pb_channel_combo();
    }

    unsafe fn refresh_pb_channel_combo(&mut self) {
        let cmb_chl = self.controls.cmb_pb_chl;
        let prev_sel = SendMessageW(cmb_chl, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        SendMessageW(cmb_chl, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        self.pb_channels.clear();

        if let Some(dev) = self.selected_pb_device() {
            if let Some(st) = self.device_states.get(&dev.id) {
                for ch in &st.channels {
                    let lbl = format!("CH{:02} — {}", ch.channel_num, ch.name);
                    let w = wide(&lbl);
                    SendMessageW(cmb_chl, CB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
                    self.pb_channels.push(ch.clone());
                }
            }
        }
        if !self.pb_channels.is_empty() {
            let idx = if prev_sel >= 0 && (prev_sel as usize) < self.pb_channels.len() {
                prev_sel as usize
            } else {
                0
            };
            SendMessageW(cmb_chl, CB_SETCURSEL, WPARAM(idx), LPARAM(0));
        }
    }

    unsafe fn shift_playback_date(&mut self, delta_days: i64) {
        let cur_text = get_hwnd_text(self.controls.edt_pb_date);
        let base = chrono::NaiveDate::parse_from_str(cur_text.trim(), "%Y-%m-%d")
            .unwrap_or_else(|_| chrono::Local::now().date_naive());
        let next = base + chrono::Duration::days(delta_days);
        let next_str = next.format("%Y-%m-%d").to_string();
        set_hwnd_text(self.controls.edt_pb_date, &next_str);
        self.pb_current_date = next_str;
        self.trigger_playback_search();
    }

    unsafe fn trigger_playback_search(&mut self) {
        let Some(dev) = self.selected_pb_device() else {
            self.set_status("Vui lòng chọn đầu ghi.");
            return;
        };
        let Some(ch) = self.selected_pb_channel() else {
            self.set_status("Đầu ghi chưa đồng bộ danh sách kênh. Hãy nhấn 'Làm mới'.");
            return;
        };
        let date_str = get_hwnd_text(self.controls.edt_pb_date).trim().to_string();
        if chrono::NaiveDate::parse_from_str(&date_str, "%Y-%m-%d").is_err() {
            self.set_status("Ngày không hợp lệ (định dạng YYYY-MM-DD, ví dụ 2026-12-21).");
            return;
        }
        if self.pb_worker.is_some() {
            self.stop_playback();
        }
        self.pb_current_date = date_str.clone();
        self.pb_searching = true;
        self.pb_note = Some("Đang tìm bản ghi trên đầu ghi...".to_string());
        let resolved = self.device_protocols.get(&dev.id).copied();
        let discovered_rtsp = self.device_states.get(&dev.id).map(|s| s.info.rtsp_port);
        let rtsp_port = dev.effective_rtsp_port(discovered_rtsp);
        let tx = self.bg_tx.clone();
        let hwnd_raw = self.hwnd_main.0;
        let ch_num = ch.channel_num;
        let _ = ch_num;

        self.set_status(&format!("Đang tìm bản ghi {} ngày {date_str}...", ch.name));
        let _ = InvalidateRect(self.controls.pb_canvas, None, false);

        thread::spawn(move || {
            let result = nvr::search_recordings(&dev, resolved, &ch, &date_str, rtsp_port);
            let _ = tx.send(BgEvent::PlaybackSearched { result });
            let _ = PostMessageW(HWND(hwnd_raw), WM_APP_BG_EVENT, WPARAM(0), LPARAM(0));
        });
    }

    unsafe fn start_playback_at(&mut self, start_sec: u32, end_sec: u32) {
        let Some(dev) = self.selected_pb_device() else {
            return;
        };
        let Some(ch) = self.selected_pb_channel() else {
            return;
        };
        let discovered_rtsp = self.device_states.get(&dev.id).map(|s| s.info.rtsp_port);
        let rtsp_port = dev.effective_rtsp_port(discovered_rtsp);
        let resolved = self.device_protocols.get(&dev.id).copied();
        let safe_end = end_sec.max(start_sec.saturating_add(60)).min(86400);
        let url = match nvr::build_playback_rtsp_url(
            &dev,
            resolved,
            &ch,
            rtsp_port,
            &self.pb_current_date,
            start_sec,
            safe_end,
            &self.pb_segments,
        ) {
            Ok(u) => u,
            Err(msg) => {
                self.set_status(&msg);
                return;
            }
        };

        self.stop_playback();
        let hwnd_raw = self.hwnd_main.0;
        let notify_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = PostMessageW(HWND(hwnd_raw), WM_APP_PB_FRAME_READY, WPARAM(0), LPARAM(0));
        });
        let worker = PlaybackWorkerHandle::start(
            ch.name.clone(),
            self.pb_current_date.clone(),
            start_sec,
            safe_end,
            url,
            if dev.username.is_empty() {
                None
            } else {
                Some(dev.username.clone())
            },
            if dev.password.is_empty() {
                None
            } else {
                Some(dev.password.clone())
            },
            self.pb_speed,
            self.config.snapshots_dir.clone(),
            self.config.recordings_dir.clone(),
            Some(notify_cb),
        );
        self.pb_worker = Some(worker);
        self.pb_current_sec = Some(start_sec);
        self.pb_cached_frame = None;
        self.pb_cached_seq = 0;
        self.set_status(&format!(
            "Đang phát lại {} — {} {} (tốc độ {}×)",
            ch.name,
            self.pb_current_date,
            format_hms(start_sec),
            self.pb_speed
        ));
        self.update_pb_buttons();
        let _ = InvalidateRect(self.controls.pb_canvas, None, false);
        let _ = InvalidateRect(self.controls.pb_timeline, None, false);
    }

    unsafe fn stop_playback(&mut self) {
        if let Some(w) = self.pb_worker.take() {
            w.stop_async();
        }
        self.pb_cached_frame = None;
        self.pb_cached_seq = 0;
        self.update_pb_buttons();
        let _ = InvalidateRect(self.controls.pb_canvas, None, false);
        let _ = InvalidateRect(self.controls.pb_timeline, None, false);
    }

    unsafe fn seek_playback_relative(&mut self, delta_sec: i32) {
        let base = self
            .pb_current_sec
            .or_else(|| self.pb_segments.first().map(|s| s.start_sec))
            .unwrap_or(0);
        let target = (base as i32 + delta_sec).clamp(0, 86399) as u32;
        let end_sec = self
            .pb_segments
            .iter()
            .find(|s| target >= s.start_sec && target <= s.end_sec)
            .map(|s| s.end_sec)
            .or_else(|| self.pb_segments.last().map(|s| s.end_sec))
            .unwrap_or(86400);
        self.start_playback_at(target, end_sec);
    }

    fn update_pb_buttons(&self) {
        let is_rec = self
            .pb_worker
            .as_ref()
            .map(|w| w.is_recording())
            .unwrap_or(false);
        set_hwnd_text_if_changed(
            self.controls.btn_pb_rec,
            if is_rec { "Dừng lưu MP4" } else { "Lưu đoạn MP4" },
        );
        let is_paused = self
            .pb_worker
            .as_ref()
            .map(|w| w.is_paused())
            .unwrap_or(false);
        set_hwnd_text_if_changed(
            self.controls.btn_pb_play_pause,
            if is_paused { "Tiếp tục" } else { "Phát / Tạm dừng" },
        );
    }
}

unsafe extern "system" fn pb_video_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let mut needs_retry = false;
            GDI_CACHE.with(|cache_cell| {
                let Ok(mut cache) = cache_cell.try_borrow_mut() else {
                    needs_retry = true;
                    return;
                };
                let GdiPaintCache {
                    ref mut brushes,
                    ref mut pb_video_bb,
                    ..
                } = *cache;
                brushes.ensure();
                let (mem_dc, bmp_ok, _) = pb_video_bb.ensure(hdc, w, h);
                if !bmp_ok {
                    return;
                }

                FillRect(mem_dc, &rc, brushes.tile_bg);
                FrameRect(mem_dc, &rc, brushes.border);
                SetBkMode(mem_dc, TRANSPARENT);

                let painted = with_app(|app| {
                    let old_font = SelectObject(mem_dc, app.font_normal);
                    let video_rect = RECT {
                        left: 2,
                        top: dp(24),
                        right: w - 2,
                        bottom: h - 2,
                    };
                    if let Some(ref worker) = app.pb_worker {
                        let mut status = PlaybackStatus::Idle;
                        let mut fw = 0u32;
                        let mut fh = 0u32;
                        let mut fps = 0.0f32;
                        let mut kbps = 0u32;
                        let mut cur_sec = worker.start_sec;
                        let mut is_rec = false;
                        let mut toast: Option<String> = None;
                        if let Ok(sh) = worker.shared.lock() {
                            status = sh.status.clone();
                            fw = sh.width;
                            fh = sh.height;
                            fps = sh.fps;
                            kbps = sh.kbps;
                            cur_sec = sh.current_sec;
                            is_rec = sh.is_recording;
                            if let Some((ref m, ts)) = sh.last_message {
                                if ts.elapsed() < Duration::from_secs(4) {
                                    toast = Some(m.clone());
                                }
                            }
                            if sh.frame_seq != app.pb_cached_seq {
                                if let Some(ref f) = sh.latest_frame {
                                    app.pb_cached_frame = Some(Arc::clone(f));
                                    app.pb_cached_seq = sh.frame_seq;
                                }
                            }
                        }
                        app.pb_current_sec = Some(cur_sec);

                        if let Some(ref frame) = app.pb_cached_frame {
                            blit_bgra_aspect(mem_dc, frame, video_rect, false);
                        } else {
                            let txt = match &status {
                                PlaybackStatus::Connecting => "Đang kết nối luồng xem lại...",
                                PlaybackStatus::Error(e) => e.as_str(),
                                PlaybackStatus::Finished => "Đã phát hết đoạn ghi hình.",
                                _ => "Đang chờ khung hình...",
                            };
                            SetTextColor(
                                mem_dc,
                                if matches!(status, PlaybackStatus::Error(_)) {
                                    COL_RED
                                } else {
                                    COL_TEXT_MUTED
                                },
                            );
                            let mut tw = wide(txt);
                            let mut tr = video_rect;
                            DrawTextW(
                                mem_dc,
                                &mut tw,
                                &mut tr,
                                DT_CENTER | DT_VCENTER | DT_WORDBREAK,
                            );
                        }

                        let hud_rect = RECT {
                            left: 1,
                            top: 1,
                            right: w - 1,
                            bottom: dp(24),
                        };
                        FillRect(mem_dc, &hud_rect, brushes.hud_bg);
                        let st_lbl = match status {
                            PlaybackStatus::Paused => "TẠM DỪNG",
                            PlaybackStatus::Finished => "KẾT THÚC",
                            PlaybackStatus::Connecting => "ĐANG KẾT NỐI",
                            _ => "XEM LẠI",
                        };
                        let hud_text = if fw > 0 {
                            format!(
                                " [{st_lbl}]  {}  {} {}  [{}×]  {}×{}  {:.1}fps  {}kbps{}",
                                worker.cam_name,
                                worker.date_ymd,
                                format_hms(cur_sec),
                                worker.speed,
                                fw,
                                fh,
                                fps,
                                kbps,
                                if is_rec { "  ●REC" } else { "" }
                            )
                        } else {
                            format!(
                                " [{st_lbl}]  {}  {} {}  [{}×]",
                                worker.cam_name,
                                worker.date_ymd,
                                format_hms(cur_sec),
                                worker.speed
                            )
                        };
                        SetTextColor(mem_dc, if is_rec { COL_RED } else { COL_CYAN });
                        let mut hw = wide(&hud_text);
                        let mut hr = hud_rect;
                        DrawTextW(
                            mem_dc,
                            &mut hw,
                            &mut hr,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );

                        if let Some(m) = toast {
                            let mr = RECT {
                                left: dp(10),
                                top: h - dp(30),
                                right: w - dp(10),
                                bottom: h - dp(6),
                            };
                            FillRect(mem_dc, &mr, brushes.hud_bg);
                            SetTextColor(mem_dc, COL_GREEN);
                            let mut mw = wide(&m);
                            let mut mrr = mr;
                            DrawTextW(
                                mem_dc,
                                &mut mw,
                                &mut mrr,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        }
                    } else {
                        let msg = if let Some(ref note) = app.pb_note {
                            note.clone()
                        } else {
                            "Chọn đầu ghi, kênh và ngày rồi nhấn 'Tìm bản ghi' để xem lại.\nSau đó chọn một đoạn ghi hình hoặc nhấn trực tiếp lên thanh thời gian 24 giờ bên dưới.".to_string()
                        };
                        SetTextColor(mem_dc, COL_TEXT_MUTED);
                        let mut tw = wide(&msg);
                        let mut tr = RECT {
                            left: 24,
                            top: 24,
                            right: w - 24,
                            bottom: h - 24,
                        };
                        DrawTextW(mem_dc, &mut tw, &mut tr, DT_CENTER | DT_VCENTER | DT_WORDBREAK);
                    }
                    SelectObject(mem_dc, old_font);
                })
                .is_some();

                if painted {
                    pb_video_bb.has_valid_image = true;
                } else {
                    needs_retry = true;
                }
                if pb_video_bb.has_valid_image {
                    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                }
            });

            let _ = EndPaint(hwnd, &ps);
            if needs_retry {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn pb_timeline_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let pad = dp(12);
            let bar_w = (rc.right - rc.left - pad * 2).max(1);
            let ratio = ((x - pad) as f64 / bar_w as f64).clamp(0.0, 0.9999);
            let clicked_sec = (ratio * 86400.0) as u32;
            with_app(|app| {
                if app.pb_segments.is_empty() {
                    return;
                }
                let end_sec = app
                    .pb_segments
                    .iter()
                    .find(|s| clicked_sec >= s.start_sec && clicked_sec <= s.end_sec)
                    .map(|s| s.end_sec)
                    .or_else(|| {
                        app.pb_segments
                            .iter()
                            .find(|s| s.start_sec >= clicked_sec)
                            .map(|s| s.end_sec)
                    })
                    .unwrap_or(86400);
                app.start_playback_at(clicked_sec, end_sec);
            });
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let mut needs_retry = false;
            GDI_CACHE.with(|cache_cell| {
                let Ok(mut cache) = cache_cell.try_borrow_mut() else {
                    needs_retry = true;
                    return;
                };
                let GdiPaintCache {
                    ref mut brushes,
                    ref mut pb_timeline_bb,
                    ..
                } = *cache;
                brushes.ensure();
                let (mem_dc, bmp_ok, _) = pb_timeline_bb.ensure(hdc, w, h);
                if !bmp_ok {
                    return;
                }

                FillRect(mem_dc, &rc, brushes.panel_bg);
                FrameRect(mem_dc, &rc, brushes.border);
                SetBkMode(mem_dc, TRANSPARENT);

                let pad = dp(12);
                let bar_w = (w - pad * 2).max(10);
                let bar_top = dp(20);
                let bar_bot = h - dp(18);
                let bar_rc = RECT {
                    left: pad,
                    top: bar_top,
                    right: pad + bar_w,
                    bottom: bar_bot,
                };
                FillRect(mem_dc, &bar_rc, brushes.tl_track);

                let painted = with_app(|app| {
                    let old_font = SelectObject(mem_dc, app.font_small);
                    for seg in &app.pb_segments {
                        let sx = pad + ((seg.start_sec as f64 / 86400.0) * bar_w as f64) as i32;
                        let ex = pad + ((seg.end_sec as f64 / 86400.0) * bar_w as f64) as i32;
                        let sr = RECT {
                            left: sx.max(pad),
                            top: bar_top + 1,
                            right: ex.max(sx + 2).min(pad + bar_w),
                            bottom: bar_bot - 1,
                        };
                        FillRect(mem_dc, &sr, brushes.tl_seg);
                    }

                    // Hour ticks every 2 hours
                    SetTextColor(mem_dc, COL_TEXT_MUTED);
                    for hour in (0..=24).step_by(2) {
                        let tx = pad + ((hour as f64 / 24.0) * bar_w as f64) as i32;
                        let tr = RECT {
                            left: tx,
                            top: bar_bot,
                            right: tx + 1,
                            bottom: bar_bot + 4,
                        };
                        FillRect(mem_dc, &tr, brushes.tl_tick);
                        let lbl = format!("{hour:02}");
                        let mut lw = wide(&lbl);
                        let mut lr = RECT {
                            left: (tx - 12).max(0),
                            top: bar_bot + 3,
                            right: (tx + 14).min(w),
                            bottom: h,
                        };
                        DrawTextW(mem_dc, &mut lw, &mut lr, DT_CENTER | DT_SINGLELINE);
                    }

                    // Current playhead & label
                    if let Some(cur) = app.pb_current_sec {
                        let cx = pad + ((cur as f64 / 86400.0) * bar_w as f64) as i32;
                        let cr = RECT {
                            left: (cx - 1).max(pad),
                            top: bar_top - 3,
                            right: (cx + 1).min(pad + bar_w),
                            bottom: bar_bot + 3,
                        };
                        FillRect(mem_dc, &cr, brushes.cursor_red);
                        SetTextColor(mem_dc, COL_CYAN);
                        let mut cw = wide(&format!("Vị trí: {}", format_hms(cur)));
                        let mut tr = RECT {
                            left: pad,
                            top: 2,
                            right: w - pad,
                            bottom: 18,
                        };
                        DrawTextW(mem_dc, &mut cw, &mut tr, DT_LEFT | DT_SINGLELINE);
                    } else {
                        SetTextColor(mem_dc, COL_TEXT_MUTED);
                        let mut cw =
                            wide("Thanh thời gian 24 giờ — nhấp vào vùng xanh để phát");
                        let mut tr = RECT {
                            left: pad,
                            top: 2,
                            right: w - pad,
                            bottom: 18,
                        };
                        DrawTextW(mem_dc, &mut cw, &mut tr, DT_LEFT | DT_SINGLELINE);
                    }

                    SelectObject(mem_dc, old_font);
                })
                .is_some();

                if painted {
                    pb_timeline_bb.has_valid_image = true;
                } else {
                    needs_retry = true;
                }
                if pb_timeline_bb.has_valid_image {
                    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                }
            });

            let _ = EndPaint(hwnd, &ps);
            if needs_retry {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
