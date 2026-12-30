use crate::decoder::{DecodedFrame, H264MfDecoder};
use crate::recorder::{save_snapshot, Mp4H264Recorder};
use crate::rtsp::{RtspClient, RtspConfig, VideoCodec};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamStatus {
    Connecting,
    Streaming,
    Reconnecting,
    Error(String),
    Stopped,
}

#[derive(Debug, Clone)]
pub struct SlotMetrics {
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub width: u32,
    pub height: u32,
}

pub struct SlotSharedState {
    pub status: StreamStatus,
    pub codec: VideoCodec,
    pub latest_frame: Option<Arc<DecodedFrame>>,
    pub frame_seq: u64,
    pub metrics: SlotMetrics,
    pub is_recording: bool,
    pub last_message: Option<(String, Instant)>,
    pub recording_path: Option<PathBuf>,
}

impl Default for SlotSharedState {
    fn default() -> Self {
        Self {
            status: StreamStatus::Connecting,
            codec: VideoCodec::H264,
            latest_frame: None,
            frame_seq: 0,
            metrics: SlotMetrics {
                fps: 0.0,
                bitrate_kbps: 0,
                width: 0,
                height: 0,
            },
            is_recording: false,
            last_message: None,
            recording_path: None,
        }
    }
}

pub type FrameNotifyFn = Arc<dyn Fn() + Send + Sync>;

static ACTIVE_LIVE_STREAMS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

struct ActiveStreamGuard;

impl ActiveStreamGuard {
    fn acquire() -> Self {
        ACTIVE_LIVE_STREAMS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        ACTIVE_LIVE_STREAMS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct StreamWorkerHandle {
    pub cam_key: String,
    pub cam_name: String,
    pub is_main_stream: bool,
    pub shared: Arc<Mutex<SlotSharedState>>,
    stop_flag: Arc<AtomicBool>,
    record_flag: Arc<AtomicBool>,
    snapshot_flag: Arc<AtomicBool>,
    low_cpu_flag: Arc<AtomicBool>,
    target_view_px: Arc<AtomicU32>,
    join_handle: Option<JoinHandle<()>>,
}

impl StreamWorkerHandle {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        cam_key: String,
        cam_name: String,
        rtsp_url: String,
        username: Option<String>,
        password: Option<String>,
        is_main_stream: bool,
        snapshots_dir: String,
        recordings_dir: String,
        low_cpu_flag: Arc<AtomicBool>,
        on_update: Option<FrameNotifyFn>,
    ) -> Self {
        Self::start_with_fallback(
            cam_key,
            cam_name,
            rtsp_url,
            None,
            username,
            password,
            is_main_stream,
            snapshots_dir,
            recordings_dir,
            low_cpu_flag,
            on_update,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_fallback(
        cam_key: String,
        cam_name: String,
        rtsp_url: String,
        fallback_rtsp_url: Option<String>,
        username: Option<String>,
        password: Option<String>,
        is_main_stream: bool,
        snapshots_dir: String,
        recordings_dir: String,
        low_cpu_flag: Arc<AtomicBool>,
        on_update: Option<FrameNotifyFn>,
    ) -> Self {
        let shared = Arc::new(Mutex::new(SlotSharedState::default()));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let record_flag = Arc::new(AtomicBool::new(false));
        let snapshot_flag = Arc::new(AtomicBool::new(false));
        let target_view_px = Arc::new(AtomicU32::new(0));

        let shared_t = Arc::clone(&shared);
        let stop_t = Arc::clone(&stop_flag);
        let record_t = Arc::clone(&record_flag);
        let snapshot_t = Arc::clone(&snapshot_flag);
        let low_cpu_t = Arc::clone(&low_cpu_flag);
        let target_view_t = Arc::clone(&target_view_px);
        let cam_name_t = cam_name.clone();
        let cam_key_hash: u64 = cam_key
            .bytes()
            .fold(0u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64));
        let jitter_ms = cam_key_hash % 1200;

        let join_handle = thread::spawn(move || {
            let _active_guard = ActiveStreamGuard::acquire();
            let mut active_url = rtsp_url;
            let mut pending_fallback = fallback_rtsp_url.filter(|fb| !fb.is_empty() && fb != &active_url);

            let mut decoder: Option<H264MfDecoder> = None;
            let mut recorder: Option<Mp4H264Recorder> = None;
            let mut consecutive_failures: u32 = 0;

            while !stop_t.load(Ordering::Relaxed) {
                if let Ok(mut s) = shared_t.lock() {
                    if s.frame_seq == 0 {
                        s.status = StreamStatus::Connecting;
                    } else {
                        s.status = StreamStatus::Reconnecting;
                    }
                }
                notify(&on_update);

                let rtsp_cfg = RtspConfig::live(active_url.clone(), username.clone(), password.clone());
                let mut client = match RtspClient::connect(&rtsp_cfg) {
                    Ok(c) => {
                        pending_fallback = None;
                        c
                    }
                    Err(e) => {
                        if let Some(fb_url) = pending_fallback.take() {
                            // Auto-derived sub-stream was unsupported on this camera;
                            // seamlessly fall back to main stream URL immediately.
                            active_url = fb_url;
                            continue;
                        }
                        let fatal_codec = e.contains("chưa được hỗ trợ");
                        consecutive_failures = consecutive_failures.saturating_add(1);
                        let base_secs = match consecutive_failures {
                            1 => 3u64,
                            2 => 6,
                            3 => 12,
                            _ => 25,
                        };
                        if let Ok(mut s) = shared_t.lock() {
                            s.status = StreamStatus::Error(e);
                        }
                        notify(&on_update);
                        if fatal_codec {
                            break;
                        }
                        sleep_interruptible(&stop_t, Duration::from_millis(base_secs * 1000 + jitter_ms));
                        continue;
                    }
                };

                let stream_codec = client.codec;
                if recorder.as_ref().map(|r| r.codec() != stream_codec).unwrap_or(false) {
                    sync_recorder_stop(&mut recorder, &record_t, &shared_t, &on_update);
                }
                if let Ok(mut s) = shared_t.lock() {
                    s.codec = stream_codec;
                }
                let need_new_dec = decoder
                    .as_ref()
                    .map(|d| d.codec() != stream_codec)
                    .unwrap_or(true);
                if need_new_dec {
                    match H264MfDecoder::new_for_codec(stream_codec) {
                        Ok(d) => decoder = Some(d),
                        Err(e) => {
                            client.teardown();
                            if let Ok(mut s) = shared_t.lock() {
                                s.status = StreamStatus::Error(e);
                            }
                            notify(&on_update);
                            break;
                        }
                    }
                }
                let decoder = decoder.as_mut().unwrap();

                let mut window_start = Instant::now();
                let mut last_ui_push = Instant::now() - Duration::from_secs(1);
                let mut frames_in_window = 0u32;
                let mut bytes_in_window = 0usize;
                let mut last_dims = (640u32, 360u32);
                let mut saw_keyframe = false;
                let mut session_decoded_any = false;
                let mut idle_timeouts: u32 = 0;

                while !stop_t.load(Ordering::Relaxed) {
                    let pkt_res = client.read_next_frame();
                    let frame = match pkt_res {
                        Ok(Some(f)) => {
                            idle_timeouts = 0;
                            f
                        }
                        Ok(None) => {
                            idle_timeouts = idle_timeouts.saturating_add(1);
                            if idle_timeouts >= 48 {
                                if let Ok(mut s) = shared_t.lock() {
                                    s.status = StreamStatus::Error(
                                        "Luồng RTSP không phản hồi dữ liệu.".to_string(),
                                    );
                                }
                                break;
                            }
                            sync_recorder_stop(&mut recorder, &record_t, &shared_t, &on_update);
                            continue;
                        }
                        Err(e) => {
                            if let Ok(mut s) = shared_t.lock() {
                                s.status = StreamStatus::Error(e);
                            }
                            break;
                        }
                    };

                    bytes_in_window += frame.raw_bytes;

                    // Handle direct MP4 recording start/write/stop at full frame rate (H.264 & H.265)
                    let want_rec = record_t.load(Ordering::Relaxed);
                    if want_rec && recorder.is_none() {
                        match Mp4H264Recorder::start_for_codec(
                            &cam_name_t,
                            &recordings_dir,
                            last_dims.0,
                            last_dims.1,
                            stream_codec,
                        ) {
                            Ok(r) => {
                                if let Ok(mut s) = shared_t.lock() {
                                    s.is_recording = true;
                                    s.recording_path = Some(r.path.clone());
                                    s.last_message = Some((
                                        format!(
                                            "Đang ghi: {}",
                                            r.path
                                                .file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                        ),
                                        Instant::now(),
                                    ));
                                }
                                notify(&on_update);
                                recorder = Some(r);
                            }
                            Err(e) => {
                                record_t.store(false, Ordering::Relaxed);
                                if let Ok(mut s) = shared_t.lock() {
                                    s.is_recording = false;
                                    s.last_message =
                                        Some((format!("Lỗi ghi hình: {e}"), Instant::now()));
                                }
                                notify(&on_update);
                            }
                        }
                    } else if !want_rec && recorder.is_some() {
                        sync_recorder_stop(&mut recorder, &record_t, &shared_t, &on_update);
                    }

                    if let Some(ref mut rec) = recorder {
                        rec.update_dimensions(last_dims.0, last_dims.1);
                        let _ = rec.write_annex_b_frame_ext(
                            &frame.annex_b,
                            frame.rtp_timestamp,
                            client.vps.as_deref(),
                            client.sps.as_deref(),
                            client.pps.as_deref(),
                        );
                    }

                    // Wait for the first IDR keyframe before feeding decoder so live streams
                    // never start by decoding P-frames against a blank/empty reference buffer.
                    if !saw_keyframe {
                        if frame.is_keyframe {
                            saw_keyframe = true;
                        } else {
                            continue;
                        }
                    }

                    // Decide BEFORE decoding whether we need NV12->BGRA conversion & UI repaint.
                    // Always feed H.264 frames into the MFT decoder so DPB reference frames stay
                    // intact, while skipping expensive color conversion & allocations in Low-CPU mode.
                    let want_snap_pending = snapshot_t.load(Ordering::Relaxed);
                    let active_cnt = ACTIVE_LIVE_STREAMS.load(Ordering::Relaxed);
                    let min_ui_interval = if low_cpu_t.load(Ordering::Relaxed) {
                        Duration::from_millis(100)
                    } else if is_main_stream && active_cnt >= 10 {
                        Duration::from_millis(66)
                    } else if is_main_stream && active_cnt >= 6 {
                        Duration::from_millis(40)
                    } else {
                        Duration::from_millis(16)
                    };
                    let should_extract_ui = want_snap_pending
                        || !session_decoded_any
                        || last_ui_push.elapsed() >= min_ui_interval;
                    let extract_target = if !should_extract_ui {
                        None
                    } else if want_snap_pending {
                        // Snapshots must always capture full native camera resolution
                        Some((0, 0))
                    } else {
                        let packed = target_view_t.load(Ordering::Relaxed);
                        Some((packed >> 16, packed & 0xFFFF))
                    };

                    match decoder.decode_with_target(&frame.annex_b, extract_target) {
                        Ok((decoded_list, dims_opt)) => {
                            let maybe_decoded = decoded_list.into_iter().last();
                            if maybe_decoded.is_some() || dims_opt.is_some() {
                                consecutive_failures = 0;
                                if let Some((dw, dh)) = dims_opt.or_else(|| {
                                    maybe_decoded.as_ref().map(|d| (d.width, d.height))
                                }) {
                                    last_dims = (dw, dh);
                                }

                                let elapsed = window_start.elapsed().as_secs_f32();
                                if let Some(decoded) = maybe_decoded {
                                    session_decoded_any = true;
                                    // Count ONLY frames actually rendered/pushed to UI so HUD FPS
                                    // matches displayed FPS (e.g. ~10fps in Low-CPU mode).
                                    frames_in_window += 1;

                                    let want_snap = snapshot_t.swap(false, Ordering::Relaxed);
                                    if want_snap {
                                        let msg = match save_snapshot(
                                            &decoded,
                                            &cam_name_t,
                                            &snapshots_dir,
                                        ) {
                                            Ok(p) => format!(
                                                "Đã chụp: {}",
                                                p.file_name().unwrap_or_default().to_string_lossy()
                                            ),
                                            Err(e) => format!("Lỗi chụp ảnh: {e}"),
                                        };
                                        if let Ok(mut s) = shared_t.lock() {
                                            s.last_message = Some((msg, Instant::now()));
                                        }
                                    }

                                    if let Ok(mut s) = shared_t.lock() {
                                        s.status = StreamStatus::Streaming;
                                        s.metrics.width = last_dims.0;
                                        s.metrics.height = last_dims.1;
                                        if elapsed >= 1.0 {
                                            s.metrics.fps = frames_in_window as f32 / elapsed;
                                            s.metrics.bitrate_kbps =
                                                ((bytes_in_window as f32 * 8.0) / elapsed / 1000.0)
                                                    as u32;
                                            frames_in_window = 0;
                                            bytes_in_window = 0;
                                            window_start = Instant::now();
                                        }
                                        s.latest_frame = Some(Arc::new(decoded));
                                        s.frame_seq = s.frame_seq.wrapping_add(1);
                                        last_ui_push = Instant::now();
                                    }
                                    notify(&on_update);
                                } else if elapsed >= 1.0 {
                                    if let Ok(mut s) = shared_t.lock() {
                                        s.status = StreamStatus::Streaming;
                                        s.metrics.width = last_dims.0;
                                        s.metrics.height = last_dims.1;
                                        s.metrics.fps = frames_in_window as f32 / elapsed;
                                        s.metrics.bitrate_kbps =
                                            ((bytes_in_window as f32 * 8.0) / elapsed / 1000.0)
                                                as u32;
                                        frames_in_window = 0;
                                        bytes_in_window = 0;
                                        window_start = Instant::now();
                                    }
                                }
                            }
                        }
                        Err(_err) => {
                            // Transient corruption before next IDR is normal on live RTSP
                        }
                    }
                }

                client.teardown();
                drop(client);
                if !stop_t.load(Ordering::Relaxed) {
                    if !session_decoded_any {
                        consecutive_failures = consecutive_failures.saturating_add(1);
                    }
                    let base_secs = match consecutive_failures {
                        0 => 2u64,
                        1 => 3,
                        2 => 6,
                        3 => 12,
                        _ => 25,
                    };
                    sleep_interruptible(
                        &stop_t,
                        Duration::from_millis(base_secs * 1000 + jitter_ms),
                    );
                }
            }

            if let Some(mut rec) = recorder.take() {
                let _ = rec.finish();
            }
            if let Ok(mut s) = shared_t.lock() {
                s.status = StreamStatus::Stopped;
                s.is_recording = false;
            }
        });

        Self {
            cam_key,
            cam_name,
            is_main_stream,
            shared,
            stop_flag,
            record_flag,
            snapshot_flag,
            low_cpu_flag,
            target_view_px,
            join_handle: Some(join_handle),
        }
    }

    pub fn set_target_view_size(&self, w: u32, h: u32) {
        let packed = (w.min(0xFFFF) << 16) | h.min(0xFFFF);
        self.target_view_px.store(packed, Ordering::Relaxed);
    }

    pub fn request_snapshot(&self) {
        self.snapshot_flag.store(true, Ordering::Relaxed);
    }

    pub fn is_recording(&self) -> bool {
        self.record_flag.load(Ordering::Relaxed)
    }

    pub fn toggle_recording(&self) -> bool {
        let prev = self.record_flag.load(Ordering::Relaxed);
        let next = !prev;
        self.record_flag.store(next, Ordering::Relaxed);
        next
    }

    pub fn stop_async(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }

    pub fn stop_and_join(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }

    pub fn take_join_handle_for_stop(&mut self) -> Option<JoinHandle<()>> {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.join_handle.take()
    }

    pub fn set_low_cpu(&self, enabled: bool) {
        self.low_cpu_flag.store(enabled, Ordering::Relaxed);
    }
}

impl Drop for StreamWorkerHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(jh) = self.join_handle.take() {
            thread::spawn(move || {
                let _ = jh.join();
            });
        }
    }
}

fn notify(cb: &Option<FrameNotifyFn>) {
    if let Some(f) = cb {
        f();
    }
}

fn sync_recorder_stop(
    recorder: &mut Option<Mp4H264Recorder>,
    record_flag: &AtomicBool,
    shared: &Arc<Mutex<SlotSharedState>>,
    on_update: &Option<FrameNotifyFn>,
) {
    if !record_flag.load(Ordering::Relaxed) {
        if let Some(mut rec) = recorder.take() {
            let msg = match rec.finish() {
                Ok(p) => format!(
                    "Đã lưu video: {}",
                    p.file_name().unwrap_or_default().to_string_lossy()
                ),
                Err(e) => format!("Lỗi lưu video: {e}"),
            };
            if let Ok(mut s) = shared.lock() {
                s.is_recording = false;
                s.recording_path = None;
                s.last_message = Some((msg, Instant::now()));
            }
            notify(on_update);
        }
    }
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let step = Duration::from_millis(40);
    let mut elapsed = Duration::ZERO;
    while elapsed < duration && !stop.load(Ordering::Relaxed) {
        thread::sleep(step);
        elapsed += step;
    }
}
