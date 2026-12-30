use base64::Engine;
use md5::{Digest, Md5};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(windows)]
use std::os::windows::io::AsRawSocket;
#[cfg(unix)]
use std::os::unix::io::AsRawFd;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
extern "system" {
    fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
}
#[cfg(unix)]
extern "C" {
    fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const u8, optlen: u32) -> i32;
}

const USER_AGENT: &str = "RustCamVMS/1.0";
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const HANDSHAKE_SPACING_DEFAULT: Duration = Duration::from_millis(250);
const HANDSHAKE_SPACING_TVT: Duration = Duration::from_millis(400);

static HOST_GATES: OnceLock<Mutex<HashMap<String, Arc<Mutex<Instant>>>>> = OnceLock::new();
static RTSP_DIGEST_CACHE: OnceLock<Mutex<HashMap<String, (String, String)>>> = OnceLock::new();

fn acquire_host_handshake_gate(host: &str) -> Arc<Mutex<Instant>> {
    let map_mtx = HOST_GATES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map_mtx.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(host.to_lowercase())
        .or_insert_with(|| Arc::new(Mutex::new(Instant::now() - HANDSHAKE_SPACING_TVT)))
        .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    H265,
}

impl VideoCodec {
    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::H265 => "H.265",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RtspFrame {
    pub annex_b: Vec<u8>,
    pub raw_bytes: usize,
    pub is_keyframe: bool,
    pub rtp_timestamp: u32,
}

#[derive(Debug, Clone)]
pub struct RtspConfig {
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub scale: Option<f32>,
}

impl RtspConfig {
    pub fn live(url: String, username: Option<String>, password: Option<String>) -> Self {
        Self {
            url,
            username,
            password,
            scale: None,
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedRtspUrl {
    host: String,
    port: u16,
    clean_url: String,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Debug, Clone)]
enum AuthState {
    None,
    Basic(String),
    Digest {
        username: String,
        password: String,
        realm: String,
        nonce: String,
    },
}

impl AuthState {
    fn header_value(&self, method: &str, uri: &str) -> Option<String> {
        match self {
            AuthState::None => None,
            AuthState::Basic(b64) => Some(format!("Basic {b64}")),
            AuthState::Digest {
                username,
                password,
                realm,
                nonce,
            } => {
                let ha1 = md5_hex(&format!("{username}:{realm}:{password}"));
                let ha2 = md5_hex(&format!("{method}:{uri}"));
                let response = md5_hex(&format!("{ha1}:{nonce}:{ha2}"));
                Some(format!(
                    "Digest username=\"{username}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\""
                ))
            }
        }
    }
}

struct RtspResponse {
    status_code: u16,
    status_line: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

const RTSP_RX_BUF_SIZE: usize = 32 * 1024;

struct RtspSocket {
    inner: TcpStream,
    buf: Box<[u8; RTSP_RX_BUF_SIZE]>,
    pos: usize,
    len: usize,
}

impl RtspSocket {
    fn new(inner: TcpStream) -> Self {
        Self {
            inner,
            buf: Box::new([0u8; RTSP_RX_BUF_SIZE]),
            pos: 0,
            len: 0,
        }
    }

    fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.inner.set_read_timeout(dur)
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.inner.write_all(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }

    #[inline]
    fn read_first_byte(&mut self) -> std::io::Result<u8> {
        if self.pos < self.len {
            let b = self.buf[self.pos];
            self.pos += 1;
            return Ok(b);
        }
        self.pos = 0;
        self.len = 0;
        let n = self.inner.read(&mut self.buf[..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "Kết nối RTSP đóng đột ngột",
            ));
        }
        self.len = n;
        self.pos = 1;
        Ok(self.buf[0])
    }

    fn read_exact_mid_packet(
        &mut self,
        mut dst: &mut [u8],
        max_stall: Duration,
    ) -> std::io::Result<()> {
        let avail = self.len.saturating_sub(self.pos);
        if avail > 0 {
            let take = avail.min(dst.len());
            dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            dst = &mut dst[take..];
        }
        if dst.is_empty() {
            return Ok(());
        }

        let mut stall_start = Instant::now();
        while !dst.is_empty() {
            if dst.len() >= RTSP_RX_BUF_SIZE {
                match self.inner.read(dst) {
                    Ok(0) => {
                        return Err(std::io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "Kết nối RTSP đóng đột ngột",
                        ));
                    }
                    Ok(n) => {
                        dst = &mut dst[n..];
                        stall_start = Instant::now();
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) =>
                    {
                        if stall_start.elapsed() >= max_stall {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            } else {
                self.pos = 0;
                self.len = 0;
                match self.inner.read(&mut self.buf[..]) {
                    Ok(0) => {
                        return Err(std::io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "Kết nối RTSP đóng đột ngột",
                        ));
                    }
                    Ok(n) => {
                        self.len = n;
                        let take = n.min(dst.len());
                        dst[..take].copy_from_slice(&self.buf[..take]);
                        self.pos = take;
                        dst = &mut dst[take..];
                        stall_start = Instant::now();
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                        ) =>
                    {
                        if stall_start.elapsed() >= max_stall {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    fn read_until_header_end(
        &mut self,
        initial: Option<u8>,
        max_header: usize,
        max_stall: Duration,
    ) -> std::io::Result<Vec<u8>> {
        let mut hdr = Vec::with_capacity(512);
        if let Some(first) = initial {
            hdr.push(first);
        }
        let mut stall_start = Instant::now();
        while hdr.len() < max_header {
            if self.pos < self.len {
                let b = self.buf[self.pos];
                self.pos += 1;
                hdr.push(b);
                if hdr.ends_with(b"\r\n\r\n") {
                    return Ok(hdr);
                }
                continue;
            }
            self.pos = 0;
            self.len = 0;
            match self.inner.read(&mut self.buf[..]) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "Kết nối RTSP đóng khi đọc header",
                    ));
                }
                Ok(n) => {
                    self.len = n;
                    stall_start = Instant::now();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                    ) =>
                {
                    if stall_start.elapsed() >= max_stall {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(hdr)
    }
}

pub struct RtspClient {
    stream: RtspSocket,
    rtp_pkt_buf: Vec<u8>,
    cseq: u32,
    session_id: String,
    control_base: String,
    auth: AuthState,
    last_keepalive: Instant,
    // H.264 / H.265 SDP & in-band parameter sets
    pub codec: VideoCodec,
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
    video_pt: Option<u8>,
    // RFC 6184 / RFC 7798 reassembly state
    current_au: Vec<u8>,
    current_au_ts: Option<u32>,
    current_au_raw_bytes: usize,
    current_au_has_idr: bool,
    current_au_has_vps: bool,
    current_au_has_sps: bool,
    current_au_has_pps: bool,
    fu_buf: Vec<u8>,
    fu_active: bool,
    sent_first_param_sets: bool,
    drop_all_non_ref: bool,
    last_rtp_seq: Option<u16>,
    awaiting_idr_after_loss: bool,
    pub rtp_seq_gaps: u32,
    pending_frames: VecDeque<RtspFrame>,
}

impl RtspClient {
    pub fn connect(cfg: &RtspConfig) -> Result<Self, String> {
        let parsed = parse_rtsp_url(&cfg.url)?;
        // Serialize RTSP handshakes per DVR host with adaptive spacing (400ms for TVT
        // older embedded DVRs, 250ms for others) so shared DVRs are never burst-loaded.
        let spacing = if cfg.url.to_ascii_lowercase().contains("chid=") {
            HANDSHAKE_SPACING_TVT
        } else {
            HANDSHAKE_SPACING_DEFAULT
        };
        let gate = acquire_host_handshake_gate(&parsed.host);
        let mut last_ts = gate.lock().unwrap_or_else(|e| e.into_inner());
        let elapsed = last_ts.elapsed();
        if elapsed < spacing {
            std::thread::sleep(spacing - elapsed);
        }
        let res = Self::connect_inner(cfg, parsed);
        *last_ts = Instant::now();
        res
    }

    fn connect_inner(cfg: &RtspConfig, parsed: ParsedRtspUrl) -> Result<Self, String> {
        let username = cfg
            .username
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(parsed.username);
        let password = cfg
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(parsed.password)
            .unwrap_or_default();

        let addr_str = format!("{}:{}", parsed.host, parsed.port);
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Không phân giải được địa chỉ {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("Không tìm thấy IP cho {addr_str}"))?;

        let stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(4))
            .map_err(|e| format!("Không kết nối được RTSP {addr_str}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        // Enlarge kernel TCP receive buffer to 1 MB so simultaneous Full HD IDR bursts
        // (e.g. 4x4 grid = ~33 Mbps) do not trigger TCP ZeroWindow backpressure / DVR drops.
        #[cfg(windows)]
        unsafe {
            let rcv_buf: i32 = 1_048_576;
            let _ = setsockopt(
                stream.as_raw_socket() as usize,
                0xFFFF,
                0x1002,
                &rcv_buf as *const i32 as *const u8,
                std::mem::size_of::<i32>() as i32,
            );
        }
        #[cfg(target_os = "linux")]
        unsafe {
            let rcv_buf: i32 = 1_048_576;
            let _ = setsockopt(
                stream.as_raw_fd(),
                1, // SOL_SOCKET
                8, // SO_RCVBUF
                &rcv_buf as *const i32 as *const u8,
                std::mem::size_of::<i32>() as u32,
            );
        }

        let digest_cache_key = username
            .as_deref()
            .map(|u| format!("{}:{}:{}", parsed.host.to_lowercase(), parsed.port, u));
        let initial_auth = match (&username, &password) {
            (Some(u), p) => {
                let cached = digest_cache_key.as_deref().and_then(|key| {
                    let mtx = RTSP_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                    mtx.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(key)
                        .cloned()
                });
                if let Some((realm, nonce)) = cached {
                    AuthState::Digest {
                        username: u.clone(),
                        password: p.clone(),
                        realm,
                        nonce,
                    }
                } else {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"));
                    AuthState::Basic(b64)
                }
            }
            (None, _) => AuthState::None,
        };

        let mut client = Self {
            stream: RtspSocket::new(stream),
            rtp_pkt_buf: Vec::with_capacity(8192),
            cseq: 0,
            session_id: String::new(),
            control_base: parsed.clean_url.clone(),
            auth: initial_auth,
            last_keepalive: Instant::now(),
            codec: VideoCodec::H264,
            vps: None,
            sps: None,
            pps: None,
            video_pt: None,
            current_au: Vec::with_capacity(64 * 1024),
            current_au_ts: None,
            current_au_raw_bytes: 0,
            current_au_has_idr: false,
            current_au_has_vps: false,
            current_au_has_sps: false,
            current_au_has_pps: false,
            fu_buf: Vec::with_capacity(64 * 1024),
            fu_active: false,
            sent_first_param_sets: false,
            drop_all_non_ref: {
                let lower_url = cfg.url.to_ascii_lowercase();
                lower_url.contains("chid=") && lower_url.contains("streamtype=main")
            },
            last_rtp_seq: None,
            awaiting_idr_after_loss: false,
            rtp_seq_gaps: 0,
            pending_frames: VecDeque::new(),
        };

        // DESCRIBE with optional Digest auth retry
        let mut describe_resp = client.send_rtsp_request(
            "DESCRIBE",
            &parsed.clean_url,
            &[("Accept", "application/sdp")],
        )?;

        if describe_resp.status_code == 401 {
            if let Some(ref u) = username {
                if let Some(www_auth) = describe_resp.headers.get("www-authenticate") {
                    if let Some((realm, nonce)) = parse_digest_challenge(www_auth) {
                        if let Some(ref key) = digest_cache_key {
                            let mtx = RTSP_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                            mtx.lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(key.clone(), (realm.clone(), nonce.clone()));
                        }
                        client.auth = AuthState::Digest {
                            username: u.clone(),
                            password: password.clone(),
                            realm,
                            nonce,
                        };
                        describe_resp = client.send_rtsp_request(
                            "DESCRIBE",
                            &parsed.clean_url,
                            &[("Accept", "application/sdp")],
                        )?;
                    }
                }
            }
        }

        if describe_resp.status_code != 200 {
            return Err(format!("RTSP DESCRIBE thất bại: {}", describe_resp.status_line));
        }

        let content_base = describe_resp
            .headers
            .get("content-base")
            .cloned()
            .unwrap_or_else(|| parsed.clean_url.clone());
        client.control_base = content_base.clone();

        let sdp_text = String::from_utf8_lossy(&describe_resp.body);
        let parsed_sdp = parse_video_sdp(&sdp_text)?;
        client.codec = parsed_sdp.codec;
        client.vps = parsed_sdp.vps;
        client.sps = parsed_sdp.sps;
        client.pps = parsed_sdp.pps;
        client.video_pt = parsed_sdp.video_pt;

        let setup_url = resolve_track_url(&content_base, parsed_sdp.video_control.as_deref());

        // SETUP over TCP interleaved
        let setup_resp = client.send_rtsp_request(
            "SETUP",
            &setup_url,
            &[("Transport", "RTP/AVP/TCP;unicast;interleaved=0-1")],
        )?;
        if setup_resp.status_code != 200 {
            return Err(format!("RTSP SETUP thất bại: {}", setup_resp.status_line));
        }

        let session_header = setup_resp
            .headers
            .get("session")
            .ok_or_else(|| "RTSP SETUP thiếu header Session".to_string())?;
        client.session_id = session_header
            .split(';')
            .next()
            .unwrap_or(session_header)
            .trim()
            .to_string();

        // PLAY
        let session_id = client.session_id.clone();
        let scale_str = cfg.scale.map(|s| format!("{s:.2}"));
        let mut play_headers: Vec<(&str, &str)> =
            vec![("Session", &session_id), ("Range", "npt=0.000-")];
        if let Some(ref sc) = scale_str {
            play_headers.push(("Scale", sc.as_str()));
        }
        let play_resp = client.send_rtsp_request("PLAY", &content_base, &play_headers)?;
        if play_resp.status_code != 200 {
            return Err(format!("RTSP PLAY thất bại: {}", play_resp.status_line));
        }

        let _ = client.stream.set_read_timeout(Some(Duration::from_millis(250)));
        client.last_keepalive = Instant::now();
        Ok(client)
    }

    pub fn pause(&mut self) -> Result<(), String> {
        if self.session_id.is_empty() {
            return Ok(());
        }
        let sid = self.session_id.clone();
        let base = self.control_base.clone();
        self.send_rtsp_request_no_wait("PAUSE", &base, &[("Session", &sid)])
    }

    pub fn resume(&mut self, scale: Option<f32>) -> Result<(), String> {
        if self.session_id.is_empty() {
            return Ok(());
        }
        self.last_rtp_seq = None;
        let sid = self.session_id.clone();
        let base = self.control_base.clone();
        let scale_str = scale.map(|s| format!("{s:.2}"));
        let mut hdrs: Vec<(&str, &str)> = vec![("Session", &sid)];
        if let Some(ref sc) = scale_str {
            hdrs.push(("Scale", sc.as_str()));
        }
        self.send_rtsp_request_no_wait("PLAY", &base, &hdrs)
    }

    pub fn keepalive(&mut self) -> Result<(), String> {
        if self.session_id.is_empty() || self.last_keepalive.elapsed() < KEEPALIVE_INTERVAL {
            return Ok(());
        }
        let sid = self.session_id.clone();
        let base = self.control_base.clone();
        self.send_rtsp_request_no_wait("OPTIONS", &base, &[("Session", &sid)])?;
        self.last_keepalive = Instant::now();
        Ok(())
    }

    pub fn teardown(&mut self) {
        if !self.session_id.is_empty() {
            let sid = self.session_id.clone();
            let base = self.control_base.clone();
            let _ = self.send_rtsp_request_no_wait(
                "TEARDOWN",
                &base,
                &[("Session", &sid), ("Connection", "close")],
            );
            self.session_id.clear();
            let _ = self.stream.inner.shutdown(std::net::Shutdown::Write);
            let _ = self.stream.set_read_timeout(Some(Duration::from_millis(40)));
            let mut drain_buf = [0u8; 4096];
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(75) {
                match self.stream.inner.read(&mut drain_buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            let _ = self.stream.inner.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Reads the next completed H.264 Access Unit (Annex-B formatted) over interleaved TCP.
    pub fn read_next_frame(&mut self) -> Result<Option<RtspFrame>, String> {
        if let Some(queued) = self.pending_frames.pop_front() {
            return Ok(Some(queued));
        }
        loop {
            if self.last_keepalive.elapsed() >= KEEPALIVE_INTERVAL {
                let sid = self.session_id.clone();
                let base = self.control_base.clone();
                if let Err(e) = self.send_rtsp_request_no_wait("OPTIONS", &base, &[("Session", &sid)]) {
                    return Err(format!("Lỗi gửi keepalive RTSP: {e}"));
                }
                self.last_keepalive = Instant::now();
            }

            let first_byte = match self.stream.read_first_byte() {
                Ok(b) => b,
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                    return Ok(None);
                }
                Err(e) => {
                    return Err(format!("Mất kết nối luồng RTSP: {e}"));
                }
            };

            if first_byte == 0x24 {
                // Interleaved RTP/RTCP frame: '$' <channel> <len_hi> <len_lo> <payload>
                let mut hdr = [0u8; 3];
                self.stream
                    .read_exact_mid_packet(&mut hdr, Duration::from_secs(12))
                    .map_err(|e| format!("Lỗi đọc header interleaved RTP: {e}"))?;
                let channel = hdr[0];
                let pkt_len = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
                let mut pkt_buf = std::mem::take(&mut self.rtp_pkt_buf);
                pkt_buf.resize(pkt_len, 0);
                let read_res = if pkt_len > 0 {
                    self.stream
                        .read_exact_mid_packet(&mut pkt_buf[..pkt_len], Duration::from_secs(12))
                } else {
                    Ok(())
                };
                if let Err(e) = read_res {
                    self.rtp_pkt_buf = pkt_buf;
                    return Err(format!("Lỗi đọc payload RTP ({pkt_len} bytes): {e}"));
                }
                let maybe_frame = if channel == 0 {
                    self.process_rtp_packet(&pkt_buf[..pkt_len])
                } else {
                    None
                };
                self.rtp_pkt_buf = pkt_buf;
                if let Some(frame) = maybe_frame {
                    return Ok(Some(frame));
                }
            } else {
                // Non-'$' bytes: interleaved RTSP response (e.g. reply to OPTIONS keepalive)
                self.skip_rtsp_reply_after_first_byte(first_byte)?;
            }
        }
    }

    fn skip_rtsp_reply_after_first_byte(&mut self, first: u8) -> Result<(), String> {
        let buf = self
            .stream
            .read_until_header_end(Some(first), 8192, Duration::from_secs(12))
            .map_err(|e| format!("Lỗi đọc phản hồi keepalive RTSP: {e}"))?;
        let header_str = String::from_utf8_lossy(&buf);
        let mut content_len = 0usize;
        for line in header_str.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if content_len > 0 && content_len < 1_048_576 {
            let mut body = std::mem::take(&mut self.rtp_pkt_buf);
            body.resize(content_len, 0);
            let res = self
                .stream
                .read_exact_mid_packet(&mut body[..content_len], Duration::from_secs(12));
            self.rtp_pkt_buf = body;
            res.map_err(|e| format!("Lỗi đọc body keepalive RTSP: {e}"))?;
        }
        Ok(())
    }

    fn process_rtp_packet(&mut self, pkt: &[u8]) -> Option<RtspFrame> {
        if pkt.len() < 12 {
            return None;
        }
        let version = (pkt[0] >> 6) & 0x03;
        if version != 2 {
            return None;
        }
        let padding = (pkt[0] & 0x20) != 0;
        let extension = (pkt[0] & 0x10) != 0;
        let cc = (pkt[0] & 0x0F) as usize;
        let marker = (pkt[1] & 0x80) != 0;
        let pt = pkt[1] & 0x7F;
        if let Some(want_pt) = self.video_pt {
            if pt != want_pt {
                return None;
            }
        }
        let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
        if let Some(prev_seq) = self.last_rtp_seq {
            if seq != prev_seq.wrapping_add(1) {
                self.rtp_seq_gaps = self.rtp_seq_gaps.saturating_add(1);
                self.fu_active = false;
                self.fu_buf.clear();
                self.current_au.clear();
                self.current_au_raw_bytes = 0;
                self.current_au_has_idr = false;
                self.current_au_has_vps = false;
                self.current_au_has_sps = false;
                self.current_au_has_pps = false;
                self.current_au_ts = None;
                self.awaiting_idr_after_loss = true;
            }
        }
        self.last_rtp_seq = Some(seq);
        let timestamp = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);

        let mut offset = 12 + cc * 4;
        if offset >= pkt.len() {
            return None;
        }
        if extension {
            if offset + 4 > pkt.len() {
                return None;
            }
            let ext_words = u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]) as usize;
            offset += 4 + ext_words * 4;
            if offset >= pkt.len() {
                return None;
            }
        }

        let mut end = pkt.len();
        if padding {
            let pad_len = pkt[end - 1] as usize;
            if pad_len == 0 || pad_len > end - offset {
                return None;
            }
            end -= pad_len;
        }

        let payload = &pkt[offset..end];
        if payload.is_empty() {
            return None;
        }

        // Flush previous access unit if RTP timestamp advanced without marker bit
        let mut flushed: Option<RtspFrame> = None;
        if let Some(prev_ts) = self.current_au_ts {
            if prev_ts != timestamp && !self.current_au.is_empty() {
                flushed = self.take_current_au(prev_ts);
            }
        }
        self.current_au_ts = Some(timestamp);
        self.current_au_raw_bytes += pkt.len();

        match self.codec {
            VideoCodec::H264 => {
                // RFC 6184 H.264 RTP depacketization
                let nal_type = payload[0] & 0x1F;
                match nal_type {
                    1..=23 => {
                        self.fu_active = false;
                        self.append_nal(payload);
                    }
                    24 => {
                        // STAP-A aggregation packet
                        self.fu_active = false;
                        let mut pos = 1usize;
                        while pos + 2 <= payload.len() {
                            let n_len =
                                u16::from_be_bytes([payload[pos], payload[pos + 1]]) as usize;
                            pos += 2;
                            if n_len == 0 || pos + n_len > payload.len() {
                                break;
                            }
                            self.append_nal(&payload[pos..pos + n_len]);
                            pos += n_len;
                        }
                    }
                    28 => {
                        // FU-A fragmentation unit
                        if payload.len() >= 2 {
                            let fu_indicator = payload[0];
                            let fu_header = payload[1];
                            let start_bit = (fu_header & 0x80) != 0;
                            let end_bit = (fu_header & 0x40) != 0;
                            let frag_nal_type = fu_header & 0x1F;
                            if start_bit {
                                self.fu_buf.clear();
                                let reconstructed_hdr = (fu_indicator & 0xE0) | frag_nal_type;
                                self.fu_buf.push(reconstructed_hdr);
                                self.fu_buf.extend_from_slice(&payload[2..]);
                                self.fu_active = true;
                            } else if self.fu_active {
                                self.fu_buf.extend_from_slice(&payload[2..]);
                            }
                            if end_bit && self.fu_active {
                                self.fu_active = false;
                                let nal = std::mem::take(&mut self.fu_buf);
                                self.append_nal(&nal);
                                self.fu_buf = nal;
                                self.fu_buf.clear();
                            }
                        }
                    }
                    _ => {}
                }
            }
            VideoCodec::H265 => {
                // RFC 7798 HEVC/H.265 RTP depacketization (2-byte NAL header)
                if payload.len() >= 2 {
                    let pkt_nal_type = (payload[0] >> 1) & 0x3F;
                    match pkt_nal_type {
                        0..=47 => {
                            self.fu_active = false;
                            self.append_nal(payload);
                        }
                        48 => {
                            // AP aggregation packet
                            self.fu_active = false;
                            let mut pos = 2usize;
                            while pos + 2 <= payload.len() {
                                let n_len =
                                    u16::from_be_bytes([payload[pos], payload[pos + 1]]) as usize;
                                pos += 2;
                                if n_len == 0 || pos + n_len > payload.len() {
                                    break;
                                }
                                self.append_nal(&payload[pos..pos + n_len]);
                                pos += n_len;
                            }
                        }
                        49 => {
                            // FU fragmentation unit (2-byte PayloadHdr + 1-byte FU header)
                            if payload.len() >= 3 {
                                let h0_in = payload[0];
                                let h1_in = payload[1];
                                let fu_header = payload[2];
                                let start_bit = (fu_header & 0x80) != 0;
                                let end_bit = (fu_header & 0x40) != 0;
                                let fu_type = fu_header & 0x3F;
                                if start_bit {
                                    self.fu_buf.clear();
                                    let h0 = (h0_in & 0x81) | (fu_type << 1);
                                    self.fu_buf.push(h0);
                                    self.fu_buf.push(h1_in);
                                    self.fu_buf.extend_from_slice(&payload[3..]);
                                    self.fu_active = true;
                                } else if self.fu_active {
                                    self.fu_buf.extend_from_slice(&payload[3..]);
                                }
                                if end_bit && self.fu_active {
                                    self.fu_active = false;
                                    let nal = std::mem::take(&mut self.fu_buf);
                                    self.append_nal(&nal);
                                    self.fu_buf = nal;
                                    self.fu_buf.clear();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if marker && !self.current_au.is_empty() {
            let out = self.take_current_au(timestamp);
            if let Some(f) = flushed {
                if let Some(o) = out {
                    self.pending_frames.push_back(o);
                }
                return Some(f);
            }
            return out;
        }

        flushed
    }

    fn append_nal(&mut self, nal: &[u8]) {
        if nal.is_empty() {
            return;
        }
        match self.codec {
            VideoCodec::H264 => {
                let ntype = nal[0] & 0x1F;
                match ntype {
                    7 => {
                        self.sps = Some(nal.to_vec());
                        self.current_au_has_sps = true;
                    }
                    8 => {
                        self.pps = Some(nal.to_vec());
                        self.current_au_has_pps = true;
                    }
                    5 => {
                        self.current_au_has_idr = true;
                    }
                    _ => {}
                }
            }
            VideoCodec::H265 => {
                if nal.len() < 2 {
                    return;
                }
                let ntype = (nal[0] >> 1) & 0x3F;
                match ntype {
                    32 => {
                        self.vps = Some(nal.to_vec());
                        self.current_au_has_vps = true;
                    }
                    33 => {
                        self.sps = Some(nal.to_vec());
                        self.current_au_has_sps = true;
                    }
                    34 => {
                        self.pps = Some(nal.to_vec());
                        self.current_au_has_pps = true;
                    }
                    // IRAP pictures: BLA_W_LP (16) ..= CRA_NUT (21)
                    16..=21 => {
                        self.current_au_has_idr = true;
                    }
                    _ => {}
                }
            }
        }
        self.current_au.extend_from_slice(&[0, 0, 0, 1]);
        self.current_au.extend_from_slice(nal);
    }

    fn take_current_au(&mut self, ts: u32) -> Option<RtspFrame> {
        if self.current_au.is_empty() {
            return None;
        }

        let missing_vps = matches!(self.codec, VideoCodec::H265) && !self.current_au_has_vps;
        let need_param_sets = (self.current_au_has_idr || !self.sent_first_param_sets)
            && (missing_vps || !self.current_au_has_sps || !self.current_au_has_pps);
        let have_param_sets = self.vps.is_some() || self.sps.is_some() || self.pps.is_some();

        let raw_annex_b = if need_param_sets && have_param_sets {
            let mut out = Vec::with_capacity(self.current_au.len() + 256);
            if missing_vps {
                if let Some(ref vps) = self.vps {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(vps);
                }
            }
            if !self.current_au_has_sps {
                if let Some(ref sps) = self.sps {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(sps);
                }
            }
            if !self.current_au_has_pps {
                if let Some(ref pps) = self.pps {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(pps);
                }
            }
            out.extend_from_slice(&self.current_au);
            self.sent_first_param_sets = true;
            self.current_au.clear();
            out
        } else {
            let has_all_ps = self.current_au_has_sps
                && self.current_au_has_pps
                && (self.codec == VideoCodec::H264 || self.current_au_has_vps);
            if has_all_ps {
                self.sent_first_param_sets = true;
            }
            let out = std::mem::take(&mut self.current_au);
            self.current_au = Vec::with_capacity(64 * 1024);
            out
        };

        let (annex_b, had_garbage, drop_non_ref) = match self.codec {
            VideoCodec::H264 => {
                let (san, gar, first_vcl) = sanitize_h264_access_unit(&raw_annex_b);
                // On TVT 1080p/720p firmware, odd non-reference P-frames (`nri == 0`, header `0x01`)
                // suffer a heap-overread bug that can spill into stale ring-buffer slices.
                let is_non_ref = first_vcl.map(|h| (h & 0x60) == 0).unwrap_or(false);
                if gar && is_non_ref {
                    self.drop_all_non_ref = true;
                }
                let drop_nr = is_non_ref && (gar || self.drop_all_non_ref);
                (san, gar, drop_nr)
            }
            VideoCodec::H265 => (raw_annex_b, false, false),
        };

        let raw_bytes = self.current_au_raw_bytes;
        let is_keyframe = self.current_au_has_idr;
        self.current_au_raw_bytes = 0;
        self.current_au_has_idr = false;
        self.current_au_has_vps = false;
        self.current_au_has_sps = false;
        self.current_au_has_pps = false;
        self.current_au_ts = None;

        if self.awaiting_idr_after_loss {
            let clean_complete_idr = is_keyframe
                && !self.fu_active
                && !had_garbage
                && first_vcl_starts_frame(&annex_b, self.codec);
            if !clean_complete_idr {
                return None;
            }
            self.awaiting_idr_after_loss = false;
        }

        if annex_b.is_empty() || drop_non_ref {
            return None;
        }

        Some(RtspFrame {
            annex_b,
            raw_bytes,
            is_keyframe,
            rtp_timestamp: ts,
        })
    }

    fn send_rtsp_request_no_wait(
        &mut self,
        method: &str,
        uri: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<(), String> {
        self.cseq += 1;
        let mut req = format!(
            "{method} {uri} RTSP/1.0\r\nCSeq: {}\r\nUser-Agent: {USER_AGENT}\r\n",
            self.cseq
        );
        if let Some(auth_val) = self.auth.header_value(method, uri) {
            req.push_str(&format!("Authorization: {auth_val}\r\n"));
        }
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        self.stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("Lỗi ghi RTSP {method}: {e}"))?;
        let _ = self.stream.flush();
        Ok(())
    }

    fn send_rtsp_request(
        &mut self,
        method: &str,
        uri: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<RtspResponse, String> {
        self.send_rtsp_request_no_wait(method, uri, extra_headers)?;
        read_rtsp_response(&mut self.stream)
    }
}

impl Drop for RtspClient {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn read_rtsp_response(stream: &mut RtspSocket) -> Result<RtspResponse, String> {
    let header_bytes = stream
        .read_until_header_end(None, 16384, Duration::from_secs(5))
        .map_err(|e| format!("Lỗi đọc phản hồi RTSP: {e}"))?;

    let header_text = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_text.split("\r\n");
    let status_line = lines.next().unwrap_or("").to_string();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            insert_rtsp_header(&mut headers, k, v);
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        stream
            .read_exact_mid_packet(&mut body, Duration::from_secs(5))
            .map_err(|e| format!("Lỗi đọc nội dung phản hồi RTSP ({content_length} bytes): {e}"))?;
    }

    Ok(RtspResponse {
        status_code,
        status_line,
        headers,
        body,
    })
}

/// Automatically suggests a companion Sub-stream RTSP URL from a Main-stream RTSP URL
/// across common IP camera & NVR conventions (Hikvision/HiLook, Dahua/KBVision/Imou,
/// TVT NVMS, Uniview, TP-Link Tapo/VIGI, Reolink, and generic ONVIF paths).
pub fn suggest_sub_stream_url(main_url: &str) -> Option<String> {
    let trimmed = main_url.trim();
    if trimmed.len() < 10 || !trimmed[..7].eq_ignore_ascii_case("rtsp://") {
        return None;
    }
    let after_scheme = &trimmed[7..];
    let slash_rel = after_scheme.find('/')?;
    let slash_idx = 7 + slash_rel;
    let authority = &trimmed[..slash_idx];
    let path_and_query = &trimmed[slash_idx..];

    let (path, query) = match path_and_query.find('?') {
        Some(q) => (&path_and_query[..q], &path_and_query[q..]),
        None => (path_and_query, ""),
    };

    // 1. Parameter conventions in query or path (Dahua subtype=0, TVT /chID=1&streamType=main)
    let pq_lower = path_and_query.to_ascii_lowercase();
    if let Some(pos) = pq_lower.find("subtype=0") {
        let after = pos + "subtype=0".len();
        if after == pq_lower.len() || !pq_lower.as_bytes()[after].is_ascii_digit() {
            return Some(format!(
                "{authority}{}subtype=1{}",
                &path_and_query[..pos],
                &path_and_query[after..]
            ));
        }
    }
    if let Some(pos) = pq_lower.find("streamtype=main") {
        let key_orig = &path_and_query[pos..pos + "streamtype=".len()];
        let after = pos + "streamtype=main".len();
        return Some(format!(
            "{authority}{}{key_orig}sub{}",
            &path_and_query[..pos],
            &path_and_query[after..]
        ));
    }
    if !query.is_empty() {
        let q_lower = query.to_ascii_lowercase();
        if let Some(pos) = q_lower.find("stream=0") {
            let after = pos + "stream=0".len();
            if after == q_lower.len() || !q_lower.as_bytes()[after].is_ascii_digit() {
                return Some(format!(
                    "{authority}{path}{}stream=1{}",
                    &query[..pos],
                    &query[after..]
                ));
            }
        }
    }

    let p_lower = path.to_ascii_lowercase();

    // 2. Hikvision ISAPI: /Streaming/Channels/101 -> /Streaming/Channels/102 (or /1 -> /2)
    if let Some(pos) = p_lower.find("/streaming/channels/") {
        let num_start = pos + "/streaming/channels/".len();
        let rest = &path[num_start..];
        let num_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if num_len > 0 {
            if let Ok(ch_code) = rest[..num_len].parse::<u32>() {
                let new_code = if ch_code >= 101 && ch_code % 100 == 1 {
                    Some(ch_code + 1)
                } else if ch_code == 1 {
                    Some(2)
                } else {
                    None
                };
                if let Some(nc) = new_code {
                    return Some(format!(
                        "{authority}{}{}{nc}{}{query}",
                        &path[..pos],
                        &path[pos..num_start],
                        &rest[num_len..]
                    ));
                }
            }
        }
    }

    // 3. Legacy Hikvision: /h264/ch1/main/av_stream -> /h264/ch1/sub/av_stream
    if let Some(pos) = p_lower.find("/main/av_stream") {
        return Some(format!(
            "{authority}{}/sub/av_stream{}{query}",
            &path[..pos],
            &path[pos + "/main/av_stream".len()..]
        ));
    }

    // 4. Uniview (UNV): /unicast/c1/s0/live -> /unicast/c1/s1/live, /media/video1 -> /media/video2
    if let Some(pos) = p_lower.find("/s0/") {
        return Some(format!(
            "{authority}{}/s1/{}{query}",
            &path[..pos],
            &path[pos + 4..]
        ));
    }
    if p_lower.ends_with("/media/video1") {
        return Some(format!(
            "{authority}{}2{query}",
            &path[..path.len() - 1]
        ));
    }

    // 5. TP-Link Tapo / VIGI: /stream1 -> /stream2
    if p_lower.ends_with("/stream1") {
        return Some(format!(
            "{authority}{}2{query}",
            &path[..path.len() - 1]
        ));
    }

    // 6. Reolink: /h264Preview_01_main -> /h264Preview_01_sub
    if p_lower.ends_with("_main") {
        return Some(format!(
            "{authority}{}_sub{query}",
            &path[..path.len() - "_main".len()]
        ));
    }

    // 7. Generic /live/ch0 -> /live/ch1, /ch0_0.264 -> /ch0_1.264, /live/main -> /live/sub
    if p_lower.ends_with("/live/ch0") {
        return Some(format!(
            "{authority}{}1{query}",
            &path[..path.len() - 1]
        ));
    }
    if let Some(pos) = p_lower.find("_0.26") {
        return Some(format!(
            "{authority}{}_1.26{}{query}",
            &path[..pos],
            &path[pos + 5..]
        ));
    }
    if p_lower.ends_with("/main") {
        return Some(format!(
            "{authority}{}/sub{query}",
            &path[..path.len() - "/main".len()]
        ));
    }

    None
}

fn insert_rtsp_header(headers: &mut HashMap<String, String>, k: &str, v: &str) {
    let key = k.trim().to_lowercase();
    let val = v.trim().to_string();
    if key == "www-authenticate" {
        if let Some(existing) = headers.get("www-authenticate") {
            if existing.to_lowercase().contains("digest") && !val.to_lowercase().contains("digest")
            {
                return;
            }
        }
    }
    headers.insert(key, val);
}

struct ParsedSdp {
    video_control: Option<String>,
    video_pt: Option<u8>,
    codec: VideoCodec,
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

fn extract_sdp_fmtp_b64(line: &str, key: &str) -> Option<Vec<u8>> {
    let idx = line.find(key)?;
    let rest = &line[idx + key.len()..];
    let val = rest.split(';').next().unwrap_or(rest).trim();
    if val.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD
        .decode(val)
        .ok()
        .filter(|v| !v.is_empty())
}

/// Parses video SDP for H.264 and H.265/HEVC, tolerating TVT's non-standard `a=fmtp:60`
/// mismatch against `m=video 0 RTP/AVP 96`.
fn parse_video_sdp(sdp: &str) -> Result<ParsedSdp, String> {
    let mut in_video = false;
    let mut video_control = None;
    let mut video_pt = None;
    let mut detected_codec: Option<VideoCodec> = None;
    let mut unsupported_enc: Option<String> = None;
    let mut vps = None;
    let mut sps = None;
    let mut pps = None;

    for raw_line in sdp.lines() {
        let line = raw_line.trim();
        if line.starts_with("m=video") {
            in_video = true;
            if let Some(pt_str) = line.split_whitespace().nth(3) {
                if let Ok(pt) = pt_str.parse::<u8>() {
                    video_pt = Some(pt);
                }
            }
            continue;
        }
        if line.starts_with("m=") && !line.starts_with("m=video") {
            in_video = false;
            continue;
        }
        if !in_video {
            continue;
        }

        if let Some(ctrl) = line.strip_prefix("a=control:") {
            let c = ctrl.trim();
            if !c.is_empty() && c != "*" {
                video_control = Some(c.to_string());
            }
        } else if let Some(rtpmap) = line.strip_prefix("a=rtpmap:") {
            if let Some((pt_s, enc_part)) = rtpmap.trim().split_once(' ') {
                let pt_ok = match video_pt {
                    Some(vpt) => pt_s.trim().parse::<u8>().ok() == Some(vpt),
                    None => true,
                };
                if pt_ok {
                    let enc = enc_part.split('/').next().unwrap_or("").trim();
                    let upper = enc.to_ascii_uppercase();
                    if upper == "H264" {
                        detected_codec = Some(VideoCodec::H264);
                    } else if upper == "H265" || upper == "HEVC" {
                        detected_codec = Some(VideoCodec::H265);
                    } else if !enc.is_empty() {
                        unsupported_enc = Some(enc.to_string());
                    }
                }
            }
        } else if line.starts_with("a=fmtp:") {
            // Deliberately ignore payload type number (TVT sends a=fmtp:60 for PT 96)
            if let Some(idx) = line.find("sprop-parameter-sets=") {
                let rest = &line[idx + "sprop-parameter-sets=".len()..];
                let param = rest.split(';').next().unwrap_or(rest).trim();
                let mut parts = param.split(',');
                if let Some(s) = parts.next() {
                    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(s.trim()) {
                        if !decoded.is_empty() {
                            sps = Some(decoded);
                        }
                    }
                }
                if let Some(p) = parts.next() {
                    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(p.trim()) {
                        if !decoded.is_empty() {
                            pps = Some(decoded);
                        }
                    }
                }
            }
            if let Some(v) = extract_sdp_fmtp_b64(line, "sprop-vps=") {
                vps = Some(v);
            }
            if let Some(s) = extract_sdp_fmtp_b64(line, "sprop-sps=") {
                sps = Some(s);
            }
            if let Some(p) = extract_sdp_fmtp_b64(line, "sprop-pps=") {
                pps = Some(p);
            }
        }
    }

    let codec = match detected_codec {
        Some(c) => c,
        None => {
            if let Some(enc) = unsupported_enc {
                return Err(format!(
                    "Codec video '{enc}' chưa được hỗ trợ (hỗ trợ H.264 và H.265/HEVC)."
                ));
            }
            VideoCodec::H264
        }
    };

    Ok(ParsedSdp {
        video_control,
        video_pt,
        codec,
        vps,
        sps,
        pps,
    })
}

fn resolve_track_url(content_base: &str, control: Option<&str>) -> String {
    let Some(ctrl) = control.map(str::trim).filter(|s| !s.is_empty() && *s != "*") else {
        return content_base.to_string();
    };
    if ctrl.starts_with("rtsp://") || ctrl.starts_with("rtsps://") {
        return ctrl.to_string();
    }
    if content_base.ends_with('/') {
        format!("{content_base}{}", ctrl.trim_start_matches('/'))
    } else {
        format!("{content_base}/{}", ctrl.trim_start_matches('/'))
    }
}

fn parse_rtsp_url(url: &str) -> Result<ParsedRtspUrl, String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("rtsp://")
        .ok_or_else(|| format!("URL RTSP không hợp lệ (phải bắt đầu bằng rtsp://): {trimmed}"))?;

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    let (username, password, host_port) = if let Some((userinfo, hp)) = authority.rsplit_once('@') {
        let (u, p) = match userinfo.split_once(':') {
            Some((u, p)) => (u.to_string(), Some(p.to_string())),
            None => (userinfo.to_string(), None),
        };
        (Some(u), p, hp)
    } else {
        (None, None, authority)
    };

    let (host, port) = if let Some(after) = host_port.strip_prefix('[') {
        let end = after
            .find(']')
            .ok_or_else(|| format!("Địa chỉ IPv6 không hợp lệ: {host_port}"))?;
        let h = after[..end].to_string();
        let p = after[end + 1..]
            .strip_prefix(':')
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(554);
        (h, p)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        let port = p.parse::<u16>().unwrap_or(554);
        (h.to_string(), port)
    } else {
        (host_port.to_string(), 554)
    };

    let clean_url = if host.contains(':') {
        format!("rtsp://[{host}]:{port}{path_and_query}")
    } else {
        format!("rtsp://{host}:{port}{path_and_query}")
    };

    Ok(ParsedRtspUrl {
        host,
        port,
        clean_url,
        username,
        password,
    })
}

fn parse_digest_challenge(header: &str) -> Option<(String, String)> {
    if !header.to_lowercase().contains("digest") {
        return None;
    }
    let realm = extract_quoted_param(header, "realm")?;
    let nonce = extract_quoted_param(header, "nonce")?;
    Some((realm, nonce))
}

fn extract_quoted_param(header: &str, key: &str) -> Option<String> {
    let lower = header.to_lowercase();
    let needle = format!("{key}=");
    let idx = lower.find(&needle)?;
    let rest = header[idx + needle.len()..].trim_start();
    if let Some(after_q) = rest.strip_prefix('"') {
        let end = after_q.find('"')?;
        Some(after_q[..end].to_string())
    } else {
        let end = rest.find([',', ' ']).unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

/// Splits an Annex-B buffer into individual NAL slices (supporting both 3-byte and 4-byte start codes).
fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, 3));
                i += 3;
                continue;
            } else if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, 4));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut out = Vec::with_capacity(starts.len());
    for idx in 0..starts.len() {
        let (pos, sc_len) = starts[idx];
        let end = starts.get(idx + 1).map(|(p, _)| *p).unwrap_or(data.len());
        let nal = &data[pos + sc_len..end];
        if !nal.is_empty() {
            out.push(nal);
        }
    }
    out
}

fn first_vcl_starts_frame(annex_b: &[u8], codec: VideoCodec) -> bool {
    for nal in split_annex_b_nals(annex_b) {
        match codec {
            VideoCodec::H264 => {
                let ntype = nal[0] & 0x1F;
                if ntype == 1 || ntype == 5 {
                    return nal.len() >= 2 && (nal[1] & 0x80) != 0;
                }
            }
            VideoCodec::H265 => {
                if nal.len() >= 3 {
                    let ntype = (nal[0] >> 1) & 0x3F;
                    if ntype <= 31 {
                        // HEVC slice header first bit is `first_slice_segment_in_pic_flag`
                        return (nal[2] & 0x80) != 0;
                    }
                }
            }
        }
    }
    false
}

/// Sanitizes an H.264 Annex-B Access Unit against TVT DVR firmware heap-overread garbage:
/// - Stops at any NAL with `forbidden_zero_bit != 0` or invalid `nal_type == 0 || nal_type > 12`.
/// - Stops if a VCL slice (`nal_type == 1 || 5`) changes header byte relative to the first VCL slice
///   (e.g. a stale `0x61` ring-buffer slice leaking after an `0x01` frame).
/// - Truncates any VCL slice at the first unescaped `00 00 00` run (illegal in H.264 RBSP) and stops,
///   because TVT's heap overread begins with zero-filled memory right after the final slice payload.
///
/// Returns `(sanitized_annex_b, had_trailing_garbage, first_vcl_header)`.
pub fn sanitize_h264_access_unit(annex_b: &[u8]) -> (Vec<u8>, bool, Option<u8>) {
    let nals = split_annex_b_nals(annex_b);
    let mut out = Vec::with_capacity(annex_b.len());
    let mut first_vcl_hdr: Option<u8> = None;
    let mut vcl_slice_lens: Vec<usize> = Vec::new();
    let mut had_garbage = false;

    for nal in nals {
        let hdr = nal[0];
        let nal_type = hdr & 0x1F;

        if (hdr & 0x80) != 0 || nal_type == 0 || nal_type > 12 {
            had_garbage = true;
            break;
        }

        if nal_type == 1 || nal_type == 5 {
            if let Some(expected) = first_vcl_hdr {
                if hdr != expected {
                    had_garbage = true;
                    break;
                }
            } else {
                first_vcl_hdr = Some(hdr);
            }

            // H.264 single-frame AU cannot contain a second VCL slice with first_mb_in_slice == 0
            // (ue(v) leading 1-bit in nal[1]). That indicates ring-buffer spill into a stale frame.
            if !vcl_slice_lens.is_empty() && nal.len() >= 2 && (nal[1] & 0x80) != 0 {
                had_garbage = true;
                break;
            }

            // Detect illegal unescaped `00 00 00` inside VCL slice data (heap-overread marker),
            // while allowing legal ITU-T H.264 Annex B `trailing_zero_8bits` padding at slice end.
            if let Some(pos) = nal.windows(3).position(|w| w == [0, 0, 0]) {
                if nal[pos..].iter().all(|&b| b == 0) {
                    if pos > 1 {
                        out.extend_from_slice(&[0, 0, 0, 1]);
                        out.extend_from_slice(&nal[..pos]);
                        vcl_slice_lens.push(pos);
                    }
                    continue;
                }
                if pos > 1 {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(&nal[..pos]);
                }
                had_garbage = true;
                break;
            }

            vcl_slice_lens.push(nal.len());
        }

        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }

    // Detect non-reference P-frame tail-overread without a `00 00 00` marker (final slice
    // ballooned far larger than the average of preceding slices in the same frame).
    if !had_garbage
        && first_vcl_hdr.map(|h| (h & 0x60) == 0).unwrap_or(false)
        && vcl_slice_lens.len() >= 2
    {
        let prev_count = vcl_slice_lens.len() - 1;
        let prev_avg = vcl_slice_lens[..prev_count].iter().sum::<usize>() / prev_count;
        let last_len = *vcl_slice_lens.last().unwrap();
        if last_len > prev_avg.saturating_mul(2).saturating_add(2048) {
            had_garbage = true;
        }
    }

    (out, had_garbage, first_vcl_hdr)
}

fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut s = String::with_capacity(32);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tvt_mismatched_fmtp_sdp() {
        let sdp = "v=0\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\na=rtpmap:96 H264/90000\r\na=fmtp:60 profile-level-id=676400; sprop-parameter-sets=Z2QAKq2EAQwgCGEAQwgCGEAQwgCEO3A8ARPyoA==,aO48sA==; packetization-mode=1\r\n";
        let parsed = parse_video_sdp(sdp).expect("parse H264 SDP");
        assert_eq!(parsed.codec, VideoCodec::H264);
        assert_eq!(parsed.video_control.as_deref(), Some("trackID=0"));
        assert!(parsed.sps.is_some());
        assert!(parsed.pps.is_some());
        assert_eq!(parsed.sps.as_ref().unwrap()[0], 0x67);
        assert_eq!(parsed.pps.as_ref().unwrap()[0], 0x68);
    }

    #[test]
    fn test_resolve_track_url() {
        assert_eq!(
            resolve_track_url("rtsp://192.168.1.101:554/?chID=1&streamType=main/", Some("trackID=0")),
            "rtsp://192.168.1.101:554/?chID=1&streamType=main/trackID=0"
        );
    }

    #[test]
    fn test_preserve_digest_www_authenticate_header() {
        let mut headers = HashMap::new();
        insert_rtsp_header(
            &mut headers,
            "WWW-Authenticate",
            "Digest realm=\"Embedded Net DVR\", nonce=\"abc123\", algorithm=\"MD5\"",
        );
        insert_rtsp_header(&mut headers, "WWW-Authenticate", "Basic realm=\"/\"");
        let val = headers.get("www-authenticate").unwrap();
        assert!(val.contains("Digest"), "Expected Digest to be preserved, got: {val}");
    }

    #[test]
    fn test_parse_hikvision_playback_sdp_pt() {
        let sdp = "v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 profile-level-id=4D0014;packetization-mode=0\r\na=control:trackID=video\r\nm=audio 0 RTP/AVP 0\r\na=control:trackID=audio\r\n";
        let parsed = parse_video_sdp(sdp).expect("parse playback SDP");
        assert_eq!(parsed.codec, VideoCodec::H264);
        assert_eq!(parsed.video_pt, Some(96));
        assert_eq!(parsed.video_control.as_deref(), Some("trackID=video"));
        assert!(parsed.sps.is_none());
        assert!(parsed.pps.is_none());
    }

    #[test]
    fn test_parse_h265_sdp_and_unsupported_codec() {
        let sdp_hevc = "v=0\r\nm=video 0 RTP/AVP 96\r\na=control:rtsp://192.168.1.50:554/Streaming/Channels/101/trackID=1\r\na=rtpmap:96 H265/90000\r\na=fmtp:96 sprop-vps=QAEMAf//AWAAAAMAsAAAAwAAAwB7rAk=; sprop-sps=QgEBAWAAAAMAsAAAAwAAAwB7oAPAgBDlja5JMvTcBAQEAg==; sprop-pps=RAHA8vA8kAA=\r\n";
        let parsed = parse_video_sdp(sdp_hevc).expect("parse H265 SDP");
        assert_eq!(parsed.codec, VideoCodec::H265);
        assert_eq!(parsed.video_pt, Some(96));
        assert!(parsed.vps.is_some());
        assert!(parsed.sps.is_some());
        assert!(parsed.pps.is_some());
        assert_eq!((parsed.vps.unwrap()[0] >> 1) & 0x3F, 32);
        assert_eq!((parsed.sps.unwrap()[0] >> 1) & 0x3F, 33);
        assert_eq!((parsed.pps.unwrap()[0] >> 1) & 0x3F, 34);

        let sdp_bad = "v=0\r\nm=video 0 RTP/AVP 26\r\na=rtpmap:26 JPEG/90000\r\n";
        assert!(parse_video_sdp(sdp_bad).is_err());
    }

    fn make_test_slice(hdr: u8, first_byte_after_hdr: u8, total_len: usize) -> Vec<u8> {
        let mut buf = Vec::with_capacity(4 + total_len);
        buf.extend_from_slice(&[0, 0, 0, 1, hdr, first_byte_after_hdr]);
        while buf.len() < 4 + total_len {
            buf.push(0x55);
        }
        buf
    }

    #[test]
    fn test_sanitize_detects_second_frame_spill_in_non_ref_au() {
        let mut au = Vec::new();
        au.extend_from_slice(&make_test_slice(0x01, 0x80, 1000));
        au.extend_from_slice(&make_test_slice(0x01, 0x80, 900));
        let (san, had_garbage, first_vcl) = sanitize_h264_access_unit(&au);
        assert!(had_garbage, "Expected duplicate first_mb_in_slice==0 to be flagged");
        assert_eq!(first_vcl, Some(0x01));
        assert_eq!(split_annex_b_nals(&san).len(), 1);
    }

    #[test]
    fn test_sanitize_detects_tvt_tail_overread_without_zero_run() {
        let mut au = Vec::new();
        au.extend_from_slice(&make_test_slice(0x01, 0x80, 3700));
        for len in [3600usize, 3800, 3500, 16088] {
            au.extend_from_slice(&make_test_slice(0x01, 0x40, len));
        }
        let (_san, had_garbage, first_vcl) = sanitize_h264_access_unit(&au);
        assert!(had_garbage, "Expected bloated final non-ref slice to be flagged");
        assert_eq!(first_vcl, Some(0x01));
    }

    #[test]
    fn test_sanitize_preserves_clean_ref_and_single_non_ref() {
        let mut ref_au = Vec::new();
        ref_au.extend_from_slice(&make_test_slice(0x61, 0x80, 3771));
        for len in [3695usize, 4097, 3483, 1264] {
            ref_au.extend_from_slice(&make_test_slice(0x61, 0x40, len));
        }
        let (san_ref, gar_ref, fv_ref) = sanitize_h264_access_unit(&ref_au);
        assert!(!gar_ref);
        assert_eq!(fv_ref, Some(0x61));
        assert_eq!(split_annex_b_nals(&san_ref).len(), 5);

        let single_non_ref = make_test_slice(0x01, 0x80, 2048);
        let (san_nr, gar_nr, fv_nr) = sanitize_h264_access_unit(&single_non_ref);
        assert!(!gar_nr);
        assert_eq!(fv_nr, Some(0x01));
        assert_eq!(split_annex_b_nals(&san_nr).len(), 1);
    }

    #[test]
    fn test_sanitize_allows_legal_h264_trailing_zero_padding() {
        let mut au = Vec::new();
        let mut s1 = make_test_slice(0x61, 0x80, 1000);
        s1.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        au.extend_from_slice(&s1);
        au.extend_from_slice(&make_test_slice(0x61, 0x40, 1000));
        let (san, had_garbage, first_vcl) = sanitize_h264_access_unit(&au);
        assert!(!had_garbage, "Legal trailing_zero_8bits must not flag garbage");
        assert_eq!(first_vcl, Some(0x61));
        assert_eq!(split_annex_b_nals(&san).len(), 2);
    }

    fn make_loopback_rtsp_client() -> RtspClient {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        let stream = TcpStream::connect(addr).expect("connect loopback");
        let _server = listener.accept().expect("accept loopback");
        RtspClient {
            stream: RtspSocket::new(stream),
            rtp_pkt_buf: Vec::with_capacity(2048),
            cseq: 0,
            session_id: String::new(),
            control_base: String::new(),
            auth: AuthState::None,
            last_keepalive: Instant::now(),
            codec: VideoCodec::H264,
            vps: None,
            sps: None,
            pps: None,
            video_pt: Some(96),
            current_au: Vec::with_capacity(4096),
            current_au_ts: None,
            current_au_raw_bytes: 0,
            current_au_has_idr: false,
            current_au_has_vps: false,
            current_au_has_sps: false,
            current_au_has_pps: false,
            fu_buf: Vec::with_capacity(4096),
            fu_active: false,
            sent_first_param_sets: false,
            drop_all_non_ref: false,
            last_rtp_seq: None,
            awaiting_idr_after_loss: false,
            rtp_seq_gaps: 0,
            pending_frames: VecDeque::new(),
        }
    }

    fn make_rtp_packet(seq: u16, ts: u32, marker: bool, payload: &[u8]) -> Vec<u8> {
        let mut pkt = Vec::with_capacity(12 + payload.len());
        pkt.push(0x80); // V=2
        pkt.push(if marker { 0x80 | 96 } else { 96 });
        pkt.extend_from_slice(&seq.to_be_bytes());
        pkt.extend_from_slice(&ts.to_be_bytes());
        pkt.extend_from_slice(&0x1234_5678u32.to_be_bytes()); // SSRC
        pkt.extend_from_slice(payload);
        pkt
    }

    #[test]
    fn test_rtp_seq_gap_aborts_torn_fua_and_waits_for_clean_idr() {
        let mut client = make_loopback_rtsp_client();

        // Initial clean IDR (seq=1)
        let idr1 = make_rtp_packet(1, 1000, true, &[0x65, 0x80, 0xAA, 0xBB]);
        let f1 = client.process_rtp_packet(&idr1);
        assert!(f1.is_some());
        assert!(f1.unwrap().is_keyframe);
        assert_eq!(client.rtp_seq_gaps, 0);

        // Torn FU-A: start packet seq=2, then missing seq=3, end packet seq=4
        let fu_start = make_rtp_packet(2, 2000, false, &[0x7C, 0x81, 0x80, 0x11]);
        assert!(client.process_rtp_packet(&fu_start).is_none());
        let fu_end = make_rtp_packet(4, 3000, true, &[0x7C, 0x41, 0x22, 0x33]);
        assert!(client.process_rtp_packet(&fu_end).is_none());
        assert_eq!(client.rtp_seq_gaps, 1);

        // Orphaned P-frame (seq=5) must be dropped while awaiting clean IDR
        let orphan_p = make_rtp_packet(5, 4000, true, &[0x41, 0x80, 0x44, 0x55]);
        assert!(client.process_rtp_packet(&orphan_p).is_none());

        // Incomplete IDR slice (first_mb_in_slice != 0 -> nal[1] = 0x40) must be dropped
        let bad_idr = make_rtp_packet(6, 5000, true, &[0x65, 0x40, 0x66, 0x77]);
        assert!(client.process_rtp_packet(&bad_idr).is_none());

        // Clean complete IDR starting at MB 0 (seq=7) resumes decoding
        let idr2 = make_rtp_packet(7, 6000, true, &[0x65, 0x80, 0x88, 0x99]);
        let f2 = client.process_rtp_packet(&idr2);
        assert!(f2.is_some());
        assert!(f2.unwrap().is_keyframe);
        assert!(!client.awaiting_idr_after_loss);
        assert_eq!(client.rtp_seq_gaps, 1);
    }

    #[test]
    fn test_rtp_seq_u16_wraparound_is_continuous() {
        let mut client = make_loopback_rtsp_client();

        let p1 = make_rtp_packet(u16::MAX, 1000, true, &[0x65, 0x80, 0x11, 0x22]);
        assert!(client.process_rtp_packet(&p1).is_some());

        let p2 = make_rtp_packet(0, 4600, true, &[0x61, 0x80, 0x33, 0x44]);
        let f2 = client.process_rtp_packet(&p2);
        assert!(f2.is_some());
        assert!(!f2.unwrap().is_keyframe);
        assert_eq!(client.rtp_seq_gaps, 0);
        assert!(!client.awaiting_idr_after_loss);
    }

    #[test]
    fn test_hevc_rfc7798_ap_fu_and_resync_gate() {
        let mut client = make_loopback_rtsp_client();
        client.codec = VideoCodec::H265;
        client.vps = Some(vec![0x40, 0x01, 0x0C, 0x01]);
        client.sps = Some(vec![0x42, 0x01, 0x01, 0x01]);
        client.pps = Some(vec![0x44, 0x01, 0xC0, 0xF2]);

        // FU packet for IDR_W_RADL (type 19 -> PayloadHdr = [49<<1=0x62, 0x01])
        let fu_s = make_rtp_packet(1, 1000, false, &[0x62, 0x01, 0x80 | 19, 0x80, 0x11]);
        let fu_e = make_rtp_packet(2, 1000, true, &[0x62, 0x01, 0x40 | 19, 0x22, 0x33]);
        assert!(client.process_rtp_packet(&fu_s).is_none());
        let idr = client.process_rtp_packet(&fu_e).expect("expected HEVC IDR");
        assert!(idr.is_keyframe);
        let nals = split_annex_b_nals(&idr.annex_b);
        assert_eq!(nals.len(), 4, "expected VPS, SPS, PPS, IDR");
        assert_eq!((nals[0][0] >> 1) & 0x3F, 32);
        assert_eq!((nals[1][0] >> 1) & 0x3F, 33);
        assert_eq!((nals[2][0] >> 1) & 0x3F, 34);
        assert_eq!((nals[3][0] >> 1) & 0x3F, 19);
        assert_eq!(nals[3][1], 0x01);
        assert_eq!(&nals[3][2..], &[0x80, 0x11, 0x22, 0x33]);

        // AP packet (type 48 -> PayloadHdr = [0x60, 0x01]) carrying a non-IDR TRAIL_R (type 1)
        let ap_pkt = make_rtp_packet(
            3,
            4600,
            true,
            &[0x60, 0x01, 0x00, 0x04, 0x02, 0x01, 0x80, 0xAA],
        );
        let p = client.process_rtp_packet(&ap_pkt).expect("expected HEVC P");
        assert!(!p.is_keyframe);

        // Seq gap (missing seq 4) must drop orphaned P and incomplete IDR (first_slice_segment_in_pic_flag=0)
        let orphan = make_rtp_packet(5, 8200, true, &[0x02, 0x01, 0x80, 0xBB]);
        assert!(client.process_rtp_packet(&orphan).is_none());
        let partial_idr = make_rtp_packet(6, 11800, true, &[0x26, 0x01, 0x00, 0xCC]); // type 19, b2 MSB=0
        assert!(client.process_rtp_packet(&partial_idr).is_none());
        let clean_idr = make_rtp_packet(7, 15400, true, &[0x28, 0x01, 0x80, 0xDD]); // type 20 (IDR_N_LP), b2 MSB=1
        let recovered = client.process_rtp_packet(&clean_idr).expect("expected HEVC recovery IDR");
        assert!(recovered.is_keyframe);
        assert!(!client.awaiting_idr_after_loss);
    }

    #[test]
    fn test_suggest_sub_stream_url_across_vendors() {
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.64:554/Streaming/Channels/101"),
            Some("rtsp://192.168.1.64:554/Streaming/Channels/102".to_string())
        );
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.64:554/Streaming/Channels/1601?transportmode=unicast"),
            Some("rtsp://192.168.1.64:554/Streaming/Channels/1602?transportmode=unicast".to_string())
        );
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.108:554/cam/realmonitor?channel=1&subtype=0"),
            Some("rtsp://192.168.1.108:554/cam/realmonitor?channel=1&subtype=1".to_string())
        );
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.50:554/chID=1&streamType=main"),
            Some("rtsp://192.168.1.50:554/chID=1&streamType=sub".to_string())
        );
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.70:554/unicast/c1/s0/live"),
            Some("rtsp://192.168.1.70:554/unicast/c1/s1/live".to_string())
        );
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.80:554/stream1"),
            Some("rtsp://192.168.1.80:554/stream2".to_string())
        );
        // Already sub-stream -> None
        assert_eq!(
            suggest_sub_stream_url("rtsp://192.168.1.64:554/Streaming/Channels/102"),
            None
        );
    }

    #[test]
    fn test_buffered_rtsp_socket_preserves_trailing_interleaved_rtp() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_tcp = TcpStream::connect(addr).unwrap();
        let (mut server_tcp, _) = listener.accept().unwrap();

        // Server sends PLAY 200 OK immediately followed by an interleaved RTP IDR packet in 1 write!
        let rtp = make_rtp_packet(1, 9000, true, &[0x65, 0x80, 0xAA, 0xBB]);
        let mut wire = Vec::new();
        wire.extend_from_slice(b"RTSP/1.0 200 OK\r\nCSeq: 3\r\nSession: 12345\r\n\r\n");
        wire.push(0x24); // '$'
        wire.push(0x00); // channel 0
        wire.extend_from_slice(&(rtp.len() as u16).to_be_bytes());
        wire.extend_from_slice(&rtp);
        server_tcp.write_all(&wire).unwrap();

        let mut client = RtspClient {
            stream: RtspSocket::new(client_tcp),
            rtp_pkt_buf: Vec::with_capacity(2048),
            cseq: 3,
            session_id: "12345".to_string(),
            control_base: "rtsp://127.0.0.1/live".to_string(),
            auth: AuthState::None,
            last_keepalive: Instant::now(),
            codec: VideoCodec::H264,
            vps: None,
            sps: None,
            pps: None,
            video_pt: Some(96),
            current_au: Vec::with_capacity(4096),
            current_au_ts: None,
            current_au_raw_bytes: 0,
            current_au_has_idr: false,
            current_au_has_vps: false,
            current_au_has_sps: false,
            current_au_has_pps: false,
            fu_buf: Vec::with_capacity(4096),
            fu_active: false,
            sent_first_param_sets: false,
            drop_all_non_ref: false,
            last_rtp_seq: None,
            awaiting_idr_after_loss: false,
            rtp_seq_gaps: 0,
            pending_frames: VecDeque::new(),
        };

        let resp = read_rtsp_response(&mut client.stream).unwrap();
        assert_eq!(resp.status_code, 200);
        let frame = client.read_next_frame().unwrap().expect("RTP frame in same TCP chunk");
        assert!(frame.is_keyframe);
        assert_eq!(frame.rtp_timestamp, 9000);
    }

    #[test]
    fn test_teardown_sends_request_and_closes_cleanly() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_tcp = TcpStream::connect(addr).unwrap();
        let (mut server_tcp, _) = listener.accept().unwrap();

        let srv = std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            let n = server_tcp.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = server_tcp.write_all(b"RTSP/1.0 200 OK\r\nCSeq: 4\r\n\r\n");
            req
        });

        let mut client = RtspClient {
            stream: RtspSocket::new(client_tcp),
            rtp_pkt_buf: Vec::with_capacity(256),
            cseq: 3,
            session_id: "98765".to_string(),
            control_base: "rtsp://127.0.0.1/live".to_string(),
            auth: AuthState::None,
            last_keepalive: Instant::now(),
            codec: VideoCodec::H264,
            vps: None,
            sps: None,
            pps: None,
            video_pt: Some(96),
            current_au: Vec::new(),
            current_au_ts: None,
            current_au_raw_bytes: 0,
            current_au_has_idr: false,
            current_au_has_vps: false,
            current_au_has_sps: false,
            current_au_has_pps: false,
            fu_buf: Vec::new(),
            fu_active: false,
            sent_first_param_sets: false,
            drop_all_non_ref: false,
            last_rtp_seq: None,
            awaiting_idr_after_loss: false,
            rtp_seq_gaps: 0,
            pending_frames: VecDeque::new(),
        };

        client.teardown();
        assert!(client.session_id.is_empty());
        let received = srv.join().unwrap();
        assert!(received.starts_with("TEARDOWN rtsp://127.0.0.1/live RTSP/1.0"));
        assert!(received.contains("Session: 98765"));
        assert!(received.contains("Connection: close"));
    }
}
