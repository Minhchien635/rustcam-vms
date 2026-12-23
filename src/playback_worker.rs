use crate::decoder::{DecodedFrame, H264MfDecoder};
use crate::recorder::{save_snapshot, Mp4H264Recorder};
use crate::rtsp::{RtspClient, RtspConfig, VideoCodec};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub type PlaybackNotifyFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackStatus {
    Idle,
    Connecting,
    Playing,
    Paused,
    Finished,
    Error(String),
}

pub struct PlaybackShared {
    pub status: PlaybackStatus,
    pub latest_frame: Option<Arc<DecodedFrame>>,
    pub frame_seq: u64,
    pub current_sec: u32,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub kbps: u32,
    pub is_recording: bool,
    pub last_message: Option<(String, Instant)>,
}

impl Default for PlaybackShared {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Idle,
            latest_frame: None,
            frame_seq: 0,
            current_sec: 0,
            width: 0,
            height: 0,
            fps: 0.0,
            kbps: 0,
            is_recording: false,
            last_message: None,
        }
    }
}

pub struct PlaybackWorkerHandle {
    pub shared: Arc<Mutex<PlaybackShared>>,
    pub cam_name: String,
    pub date_ymd: String,
    pub start_sec: u32,
    pub end_sec: u32,
    pub speed: f32,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    snap_flag: Arc<AtomicBool>,
    rec_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl PlaybackWorkerHandle {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        cam_name: String,
        date_ymd: String,
        start_sec: u32,
        end_sec: u32,
        rtsp_url: String,
        username: Option<String>,
        password: Option<String>,
        speed: f32,
        snapshots_dir: String,
        recordings_dir: String,
        on_update: Option<PlaybackNotifyFn>,
    ) -> Self {
        let shared = Arc::new(Mutex::new(PlaybackShared {
            status: PlaybackStatus::Connecting,
            current_sec: start_sec,
            ..Default::default()
        }));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let snap_flag = Arc::new(AtomicBool::new(false));
        let rec_flag = Arc::new(AtomicBool::new(false));

        let shared_t = Arc::clone(&shared);
        let stop_t = Arc::clone(&stop_flag);
        let paused_t = Arc::clone(&paused_flag);
        let snap_t = Arc::clone(&snap_flag);
        let rec_t = Arc::clone(&rec_flag);
        let cam_name_t = cam_name.clone();

        let safe_speed = speed.clamp(0.25, 8.0);
        let join_handle = thread::spawn(move || {
            let rtsp_cfg = RtspConfig {
                url: rtsp_url,
                username,
                password,
                scale: Some(safe_speed),
            };
            let mut client = match RtspClient::connect(&rtsp_cfg) {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut s) = shared_t.lock() {
                        s.status = PlaybackStatus::Error(e);
                    }
                    notify(&on_update);
                    return;
                }
            };
            let stream_codec = client.codec;
            let mut decoder = match H264MfDecoder::new_for_codec(stream_codec) {
                Ok(d) => d,
                Err(e) => {
                    client.teardown();
                    if let Ok(mut s) = shared_t.lock() {
                        s.status = PlaybackStatus::Error(e);
                    }
                    notify(&on_update);
                    return;
                }
            };

            if let Ok(mut s) = shared_t.lock() {
                s.status = PlaybackStatus::Playing;
            }
            notify(&on_update);

            let mut recorder: Option<Mp4H264Recorder> = None;
            let mut saw_keyframe = false;
            let mut was_paused = false;
            let mut prev_rtp_ts: Option<u32> = None;
            let mut media_elapsed_ms: f64 = 0.0;
            let mut anchor_wall = Instant::now();
            let mut window_start = Instant::now();
            let mut frames_in_window = 0u32;
            let mut bytes_in_window = 0usize;
            let mut last_dims = (1280u32, 720u32);
            let mut total_decoded = 0u64;
            let mut empty_reads = 0u32;

            while !stop_t.load(Ordering::Relaxed) {
                let want_paused = paused_t.load(Ordering::Relaxed);
                if want_paused {
                    if !was_paused {
                        let _ = client.pause();
                        was_paused = true;
                        if let Ok(mut s) = shared_t.lock() {
                            s.status = PlaybackStatus::Paused;
                        }
                        notify(&on_update);
                    }
                    let _ = client.keepalive();
                    thread::sleep(Duration::from_millis(50));
                    continue;
                } else if was_paused {
                    let _ = client.resume(Some(safe_speed));
                    was_paused = false;
                    anchor_wall = Instant::now();
                    media_elapsed_ms = shared_t
                        .lock()
                        .map(|s| s.current_sec.saturating_sub(start_sec) as f64 * 1000.0)
                        .unwrap_or(media_elapsed_ms);
                    if let Ok(mut s) = shared_t.lock() {
                        s.status = PlaybackStatus::Playing;
                    }
                    notify(&on_update);
                }

                let pkt = match client.read_next_frame() {
                    Ok(Some(f)) => {
                        empty_reads = 0;
                        f
                    }
                    Ok(None) => {
                        empty_reads += 1;
                        if total_decoded > 0 && empty_reads >= 2 {
                            finish_with_status(&shared_t, PlaybackStatus::Finished, &on_update);
                            break;
                        }
                        continue;
                    }
                    Err(e) => {
                        if total_decoded > 0 {
                            finish_with_status(&shared_t, PlaybackStatus::Finished, &on_update);
                        } else {
                            finish_with_status(&shared_t, PlaybackStatus::Error(e), &on_update);
                        }
                        break;
                    }
                };

                bytes_in_window += pkt.raw_bytes;

                if !saw_keyframe {
                    if pkt.is_keyframe {
                        saw_keyframe = true;
                    } else {
                        continue;
                    }
                }

                // Handle MP4 clip export (H.264 muxer only)
                let want_rec = rec_t.load(Ordering::Relaxed);
                if want_rec && recorder.is_none() {
                    if stream_codec != VideoCodec::H264 {
                        rec_t.store(false, Ordering::Relaxed);
                        if let Ok(mut s) = shared_t.lock() {
                            s.last_message = Some((
                                "Chưa hỗ trợ lưu MP4 trực tiếp cho luồng H.265 (chụp ảnh PNG vẫn hoạt động)."
                                    .to_string(),
                                Instant::now(),
                            ));
                        }
                    } else {
                        let tag = format!("clip_{cam_name_t}");
                        match Mp4H264Recorder::start(&tag, &recordings_dir, last_dims.0, last_dims.1) {
                            Ok(r) => {
                                if let Ok(mut s) = shared_t.lock() {
                                    s.is_recording = true;
                                    s.last_message = Some((
                                        format!(
                                            "Đang lưu đoạn: {}",
                                            r.path.file_name().unwrap_or_default().to_string_lossy()
                                        ),
                                        Instant::now(),
                                    ));
                                }
                                recorder = Some(r);
                            }
                            Err(e) => {
                                rec_t.store(false, Ordering::Relaxed);
                                if let Ok(mut s) = shared_t.lock() {
                                    s.last_message =
                                        Some((format!("Lỗi lưu MP4: {e}"), Instant::now()));
                                }
                            }
                        }
                    }
                } else if !want_rec && recorder.is_some() {
                    stop_recorder(&mut recorder, &shared_t);
                }

                if let Some(ref mut rec) = recorder {
                    let _ = rec.write_annex_b_frame(
                        &pkt.annex_b,
                        pkt.rtp_timestamp,
                        client.sps.as_deref(),
                        client.pps.as_deref(),
                    );
                }

                // RTP timestamp pacing
                if let Some(prev) = prev_rtp_ts {
                    let delta_ms = pkt.rtp_timestamp.wrapping_sub(prev) as f64 / 90.0;
                    if (1.0..=2000.0).contains(&delta_ms) {
                        media_elapsed_ms += delta_ms;
                    } else {
                        anchor_wall = Instant::now();
                    }
                } else {
                    anchor_wall = Instant::now();
                }
                prev_rtp_ts = Some(pkt.rtp_timestamp);

                let target_wall_ms = media_elapsed_ms / (safe_speed as f64);
                while !stop_t.load(Ordering::Relaxed) && !paused_t.load(Ordering::Relaxed) {
                    let elapsed_ms = anchor_wall.elapsed().as_secs_f64() * 1000.0;
                    if elapsed_ms + 4.0 >= target_wall_ms {
                        break;
                    }
                    let wait = ((target_wall_ms - elapsed_ms).min(15.0)) as u64;
                    thread::sleep(Duration::from_millis(wait.max(1)));
                }

                if let Ok(frames) = decoder.decode(&pkt.annex_b) {
                    for frame in frames {
                        last_dims = (frame.width, frame.height);
                        if let Some(ref mut rec) = recorder {
                            rec.update_dimensions(frame.width, frame.height);
                        }
                        if snap_t.swap(false, Ordering::Relaxed) {
                            let tag = format!("playback_{cam_name_t}");
                            let msg = match save_snapshot(&frame, &tag, &snapshots_dir) {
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
                        frames_in_window += 1;
                        total_decoded += 1;
                        let win_secs = window_start.elapsed().as_secs_f32();
                        let cur_sec =
                            (start_sec + (media_elapsed_ms / 1000.0) as u32).min(end_sec);

                        if let Ok(mut s) = shared_t.lock() {
                            s.latest_frame = Some(Arc::new(frame));
                            s.frame_seq = s.frame_seq.wrapping_add(1);
                            s.current_sec = cur_sec;
                            s.width = last_dims.0;
                            s.height = last_dims.1;
                            if win_secs >= 1.0 {
                                s.fps = frames_in_window as f32 / win_secs;
                                s.kbps = ((bytes_in_window as f64 * 8.0 / 1000.0)
                                    / win_secs as f64) as u32;
                                frames_in_window = 0;
                                bytes_in_window = 0;
                                window_start = Instant::now();
                            }
                        }
                        notify(&on_update);
                    }
                }

                let cur_sec = (start_sec + (media_elapsed_ms / 1000.0) as u32).min(end_sec);
                if end_sec > start_sec && cur_sec >= end_sec {
                    finish_with_status(&shared_t, PlaybackStatus::Finished, &on_update);
                    break;
                }
            }

            if recorder.is_some() {
                stop_recorder(&mut recorder, &shared_t);
            }
            client.teardown();
        });

        Self {
            shared,
            cam_name,
            date_ymd,
            start_sec,
            end_sec,
            speed: safe_speed,
            stop_flag,
            paused_flag,
            snap_flag,
            rec_flag,
            join_handle: Some(join_handle),
        }
    }

    pub fn toggle_pause(&self) -> bool {
        let prev = self.paused_flag.load(Ordering::Relaxed);
        let next = !prev;
        self.paused_flag.store(next, Ordering::Relaxed);
        next
    }

    pub fn is_paused(&self) -> bool {
        self.paused_flag.load(Ordering::Relaxed)
    }

    pub fn request_snapshot(&self) {
        self.snap_flag.store(true, Ordering::Relaxed);
    }

    pub fn toggle_recording(&self) -> bool {
        let prev = self.rec_flag.load(Ordering::Relaxed);
        let next = !prev;
        self.rec_flag.store(next, Ordering::Relaxed);
        next
    }

    pub fn is_recording(&self) -> bool {
        self.rec_flag.load(Ordering::Relaxed)
    }

    pub fn stop_async(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.join_handle.take();
    }

    pub fn stop_and_join(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for PlaybackWorkerHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

fn finish_with_status(
    shared: &Arc<Mutex<PlaybackShared>>,
    status: PlaybackStatus,
    on_update: &Option<PlaybackNotifyFn>,
) {
    if let Ok(mut s) = shared.lock() {
        s.status = status;
    }
    notify(on_update);
}

fn stop_recorder(recorder: &mut Option<Mp4H264Recorder>, shared: &Arc<Mutex<PlaybackShared>>) {
    if let Some(mut rec) = recorder.take() {
        let msg = match rec.finish() {
            Ok(p) => format!(
                "Đã lưu MP4: {}",
                p.file_name().unwrap_or_default().to_string_lossy()
            ),
            Err(e) => format!("Lỗi lưu MP4: {e}"),
        };
        if let Ok(mut s) = shared.lock() {
            s.is_recording = false;
            s.last_message = Some((msg, Instant::now()));
        }
    }
}

fn notify(cb: &Option<PlaybackNotifyFn>) {
    if let Some(f) = cb {
        f();
    }
}
