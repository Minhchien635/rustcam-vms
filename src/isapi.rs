use crate::nvr::{PlaybackSearchResult, RecordingSegment};
use crate::nvms::{
    CameraChannel, ChannelOsdConfig, ChannelType, DeviceSystemInfo, DiskInfo, MotionStatus,
    NvrFullState, RecordingStatus,
};
use base64::Engine;
use md5::{Digest, Md5};
use roxmltree::{Document, Node};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone)]
struct CachedDigestChallenge {
    realm: String,
    nonce: String,
    qop: Option<String>,
    opaque: Option<String>,
    nc: u32,
}

static ISAPI_DIGEST_CACHE: OnceLock<Mutex<HashMap<String, CachedDigestChallenge>>> =
    OnceLock::new();

pub struct IsapiClient {
    pub host: String,
    pub http_port: u16,
    pub username: String,
    pub password: String,
    basic_auth_header: String,
}

impl IsapiClient {
    pub fn new(host: &str, http_port: u16, username: &str, password: &str) -> Result<Self, String> {
        let raw = format!("{username}:{password}");
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
        Ok(Self {
            host: host.trim().to_string(),
            http_port,
            username: username.to_string(),
            password: password.to_string(),
            basic_auth_header: format!("Basic {encoded}"),
        })
    }

    fn send_http_once(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        auth_header: &str,
    ) -> Result<(u16, String, Vec<u8>), String> {
        let addr_str = format!("{}:{}", self.host, self.http_port);
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Không phân giải được địa chỉ {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("Không tìm thấy IP cho {addr_str}"))?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(4))
            .map_err(|e| format!("Lỗi kết nối tới http://{addr_str}{path}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(8)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let body_bytes = body.map(|b| b.as_bytes()).unwrap_or(&[]);
        let host_hdr = if self.http_port == 80 {
            self.host.clone()
        } else {
            addr_str.clone()
        };

        let mut req = format!(
            "{method} {path} HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Authorization: {auth_header}\r\n\
             User-Agent: RustCamVMS/1.0\r\n"
        );
        if body.is_some() {
            req.push_str(&format!(
                "Content-Type: application/xml; charset=utf-8\r\n\
                 Content-Length: {}\r\n",
                body_bytes.len()
            ));
        }
        req.push_str("Connection: close\r\n\r\n");

        stream
            .write_all(req.as_bytes())
            .and_then(|_| {
                if !body_bytes.is_empty() {
                    stream.write_all(body_bytes)?;
                }
                stream.flush()
            })
            .map_err(|e| format!("Lỗi gửi yêu cầu {method} {path}: {e}"))?;

        let mut raw_resp = Vec::with_capacity(8192);
        stream
            .read_to_end(&mut raw_resp)
            .map_err(|e| format!("Lỗi đọc phản hồi từ {path}: {e}"))?;

        let header_end = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| {
                format!(
                    "Phản hồi HTTP không hợp lệ từ {path} ({} bytes)",
                    raw_resp.len()
                )
            })?;

        let header_str = String::from_utf8_lossy(&raw_resp[..header_end]).into_owned();
        let status_line = header_str.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        let body_raw = &raw_resp[header_end + 4..];
        let is_chunked = header_str.lines().any(|l| {
            let lower = l.to_lowercase();
            lower.starts_with("transfer-encoding:") && lower.contains("chunked")
        });
        let decoded_body = if is_chunked {
            decode_chunked(body_raw)
        } else {
            body_raw.to_vec()
        };

        Ok((status_code, header_str, decoded_body))
    }

    pub fn request(&self, method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
        let cache_key = self.digest_cache_key();
        let cached_hdr = {
            let mtx = ISAPI_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
            let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
            map.get_mut(&cache_key).map(|entry| {
                entry.nc = entry.nc.wrapping_add(1).max(1);
                self.format_digest_header(entry, method, path)
            })
        };

        let initial_hdr = cached_hdr.as_deref().unwrap_or(&self.basic_auth_header);
        let (mut status, mut headers, mut resp_body) =
            self.send_http_once(method, path, body, initial_hdr)?;

        if status == 401 {
            if let Some(challenge) = Self::parse_digest_challenge(&headers) {
                let digest_hdr = self.format_digest_header(&challenge, method, path);
                {
                    let mtx = ISAPI_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                    let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
                    map.insert(cache_key, challenge);
                }
                let (s2, h2, b2) = self.send_http_once(method, path, body, &digest_hdr)?;
                status = s2;
                headers = h2;
                resp_body = b2;
            }
        }

        if !(200..300).contains(&status) {
            let status_line = headers.lines().next().unwrap_or("");
            return Err(format!(
                "ISAPI {method} {path} trả về HTTP {status} ({status_line})"
            ));
        }

        Ok(String::from_utf8_lossy(&resp_body).into_owned())
    }

    fn digest_cache_key(&self) -> String {
        format!("{}:{}:{}", self.host.to_lowercase(), self.http_port, self.username)
    }

    fn parse_digest_challenge(headers: &str) -> Option<CachedDigestChallenge> {
        let challenge = headers.lines().find(|l| {
            let lower = l.to_lowercase();
            lower.starts_with("www-authenticate:") && lower.contains("digest")
        })?;
        let val = challenge.split_once(':')?.1.trim();
        let realm = extract_auth_param(val, "realm")?;
        let nonce = extract_auth_param(val, "nonce")?;
        let qop = extract_auth_param(val, "qop");
        let opaque = extract_auth_param(val, "opaque");
        Some(CachedDigestChallenge {
            realm,
            nonce,
            qop,
            opaque,
            nc: 1,
        })
    }

    fn format_digest_header(
        &self,
        ch: &CachedDigestChallenge,
        method: &str,
        uri: &str,
    ) -> String {
        let ha1 = md5_hex(&format!("{}:{}:{}", self.username, ch.realm, self.password));
        let ha2 = md5_hex(&format!("{method}:{uri}"));

        let mut hdr = if let Some(ref qop_val) = ch.qop {
            let chosen_qop = qop_val
                .split(',')
                .map(str::trim)
                .find(|q| q.eq_ignore_ascii_case("auth"))
                .unwrap_or("auth");
            let nc = format!("{:08x}", ch.nc.max(1));
            let cnonce = "a1b2c3d4";
            let response = md5_hex(&format!("{ha1}:{}:{nc}:{cnonce}:{chosen_qop}:{ha2}", ch.nonce));
            format!(
                "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", qop={chosen_qop}, nc={nc}, cnonce=\"{cnonce}\", response=\"{response}\"",
                self.username, ch.realm, ch.nonce
            )
        } else {
            let response = md5_hex(&format!("{ha1}:{}:{ha2}", ch.nonce));
            format!(
                "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\", response=\"{response}\"",
                self.username, ch.realm, ch.nonce
            )
        };

        if let Some(ref op) = ch.opaque {
            hdr.push_str(&format!(", opaque=\"{op}\""));
        }
        hdr
    }

    pub fn fetch_full_state(&self, rtsp_port_override: Option<u16>) -> Result<NvrFullState, String> {
        // 1. Device info
        let dev_xml = self.request("GET", "/ISAPI/System/deviceInfo", None)?;
        let dev_doc = parse_xml(&dev_xml, "deviceInfo")?;
        let mut info = DeviceSystemInfo {
            http_port: self.http_port,
            rtsp_port: 554,
            data_port: 8000,
            user_id: self.username.clone(),
            ..Default::default()
        };

        if let Some(m) = find_text(&dev_doc, "model") {
            info.product_model = m;
        }
        if let Some(sn) = find_text(&dev_doc, "serialNumber") {
            info.serial_number = sn;
        }
        let fw = find_text(&dev_doc, "firmwareVersion").unwrap_or_default();
        let fw_date = find_text(&dev_doc, "firmwareReleasedDate").unwrap_or_default();
        info.firmware_version = if fw_date.is_empty() {
            fw
        } else {
            format!("{fw} ({fw_date})")
        };
        if let Some(enc) = find_text(&dev_doc, "encoderVersion") {
            info.hardware_version = enc;
        }
        if let Some(mac) = find_text(&dev_doc, "macAddress") {
            info.kernel_version = mac;
        }

        // 2. Ports
        if let Ok(port_xml) = self.request("GET", "/ISAPI/Security/adminAccesses", None) {
            if let Ok(doc) = parse_xml(&port_xml, "adminAccesses") {
                for node in doc.descendants().filter(|n| n.has_tag_name("AdminAccessProtocol")) {
                    let proto = child_text(node, "protocol").unwrap_or_default();
                    let port = child_text(node, "portNo")
                        .and_then(|s| s.parse::<u16>().ok())
                        .unwrap_or(0);
                    if port == 0 {
                        continue;
                    }
                    if proto.eq_ignore_ascii_case("RTSP") {
                        info.rtsp_port = port;
                    } else if proto.eq_ignore_ascii_case("DEV_MANAGE") {
                        info.data_port = port;
                    }
                }
            }
        }
        let rtsp_port = rtsp_port_override.unwrap_or(info.rtsp_port);

        // 3. Streaming channel specs (codec, resolution, fps)
        let mut streaming_map: HashMap<u32, (String, String, String)> = HashMap::new();
        if let Ok(st_xml) = self.request("GET", "/ISAPI/Streaming/channels", None) {
            if let Ok(doc) = parse_xml(&st_xml, "Streaming/channels") {
                for node in doc.descendants().filter(|n| n.has_tag_name("StreamingChannel")) {
                    let Some(id) = child_text(node, "id").and_then(|s| s.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    if let Some(video) = node.children().find(|n| n.has_tag_name("Video")) {
                        let codec = child_text(video, "videoCodecType").unwrap_or_default();
                        let w = child_text(video, "videoResolutionWidth").unwrap_or_default();
                        let h = child_text(video, "videoResolutionHeight").unwrap_or_default();
                        let res = if !w.is_empty() && !h.is_empty() {
                            format!("{w}x{h}")
                        } else {
                            String::new()
                        };
                        let fps_raw = child_text(video, "maxFrameRate")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(0);
                        let fps = if fps_raw == 0 {
                            "Auto".to_string()
                        } else if fps_raw >= 100 {
                            format!("{}", fps_raw / 100)
                        } else {
                            fps_raw.to_string()
                        };
                        streaming_map.insert(id, (codec, res, fps));
                    }
                }
            }
        }

        // 4. Analog video input channels
        let mut channels = Vec::new();
        let ch_xml = self.request("GET", "/ISAPI/System/Video/inputs/channels", None)?;
        let ch_doc = parse_xml(&ch_xml, "Video/inputs/channels")?;
        let mut first_video_fmt = String::new();
        let mut analog_count = 0u32;

        for node in ch_doc
            .descendants()
            .filter(|n| n.has_tag_name("VideoInputChannel"))
        {
            let Some(id) = child_text(node, "id").and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let name = child_text(node, "name")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Camera {id:02}"));
            let enabled = child_text(node, "videoInputEnabled")
                .map(|s| !s.eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            let res_desc = child_text(node, "resDesc").unwrap_or_default();
            let video_fmt = child_text(node, "videoFormat").unwrap_or_default();
            if first_video_fmt.is_empty() && !video_fmt.is_empty() {
                first_video_fmt = video_fmt;
            }
            let online = is_channel_online(enabled, &res_desc);

            let (sub_codec, sub_res, sub_fps) = streaming_map
                .get(&(id * 100 + 2))
                .or_else(|| streaming_map.get(&(id * 100 + 1)))
                .cloned()
                .unwrap_or_default();

            channels.push(CameraChannel {
                guid: format!("hik-analog-{id}"),
                channel_num: id,
                name,
                chl_type: ChannelType::Analog,
                ip: self.host.clone(),
                port: self.http_port,
                manufacturer: "Hikvision".to_string(),
                online,
                recording_status: RecordingStatus::Unknown("-".to_string()),
                motion_status: MotionStatus::NoSupport,
                sub_codec,
                sub_res,
                sub_fps,
                rtsp_main_url: format!(
                    "rtsp://{}:{}/Streaming/Channels/{}01",
                    self.host, rtsp_port, id
                ),
                rtsp_sub_url: format!(
                    "rtsp://{}:{}/Streaming/Channels/{}02",
                    self.host, rtsp_port, id
                ),
            });
            analog_count += 1;
        }
        if !first_video_fmt.is_empty() {
            info.video_type = first_video_fmt;
        }

        // 5. IP Proxy channels (best-effort)
        let mut ip_status_map: HashMap<u32, bool> = HashMap::new();
        if let Ok(st_xml) = self.request("GET", "/ISAPI/ContentMgmt/InputProxy/channels/status", None)
        {
            if let Ok(doc) = parse_xml(&st_xml, "InputProxy/channels/status") {
                for node in doc
                    .descendants()
                    .filter(|n| n.has_tag_name("InputProxyChannelStatus"))
                {
                    if let Some(id) = child_text(node, "id").and_then(|s| s.parse::<u32>().ok()) {
                        let online = child_text(node, "online")
                            .map(|s| s.eq_ignore_ascii_case("true"))
                            .unwrap_or(false);
                        ip_status_map.insert(id, online);
                    }
                }
            }
        }

        if let Ok(ip_xml) = self.request("GET", "/ISAPI/ContentMgmt/InputProxy/channels", None) {
            if let Ok(doc) = parse_xml(&ip_xml, "InputProxy/channels") {
                if let Some(sz) = doc
                    .root_element()
                    .attribute("size")
                    .and_then(|s| s.parse::<u32>().ok())
                {
                    info.ip_max = sz;
                }
                for node in doc
                    .descendants()
                    .filter(|n| n.has_tag_name("InputProxyChannel"))
                {
                    let Some(id) = child_text(node, "id").and_then(|s| s.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    let name = child_text(node, "name")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("IP Camera {id:02}"));
                    let src_desc = node
                        .children()
                        .find(|n| n.has_tag_name("sourceInputPortDescriptor"));
                    let ip_addr = src_desc
                        .and_then(|d| child_text(d, "ipAddress"))
                        .unwrap_or_else(|| self.host.clone());
                    let manage_port = src_desc
                        .and_then(|d| child_text(d, "managePortNo"))
                        .and_then(|s| s.parse::<u16>().ok())
                        .unwrap_or(8000);
                    let online = ip_status_map.get(&id).copied().unwrap_or(true);
                    let base = if streaming_map.contains_key(&((analog_count + id) * 100 + 1)) {
                        analog_count + id
                    } else {
                        id
                    };
                    let (sub_codec, sub_res, sub_fps) = streaming_map
                        .get(&(base * 100 + 2))
                        .or_else(|| streaming_map.get(&(base * 100 + 1)))
                        .cloned()
                        .unwrap_or_default();

                    channels.push(CameraChannel {
                        guid: format!("hik-ip-{id}"),
                        channel_num: analog_count + id,
                        name,
                        chl_type: ChannelType::Ip,
                        ip: ip_addr,
                        port: manage_port,
                        manufacturer: "Hikvision IP".to_string(),
                        online,
                        recording_status: RecordingStatus::Unknown("-".to_string()),
                        motion_status: MotionStatus::NoSupport,
                        sub_codec,
                        sub_res,
                        sub_fps,
                        rtsp_main_url: format!(
                            "rtsp://{}:{}/Streaming/Channels/{}01",
                            self.host, rtsp_port, base
                        ),
                        rtsp_sub_url: format!(
                            "rtsp://{}:{}/Streaming/Channels/{}02",
                            self.host, rtsp_port, base
                        ),
                    });
                }
            }
        }

        info.analog_max = analog_count;
        info.total_max = info.analog_max + info.ip_max;

        // 6. HDD Storage (skip `notexist` slots)
        let mut disks = Vec::new();
        if let Ok(hdd_xml) = self.request("GET", "/ISAPI/ContentMgmt/Storage/hdd", None) {
            if let Ok(doc) = parse_xml(&hdd_xml, "Storage/hdd") {
                for node in doc.descendants().filter(|n| n.has_tag_name("hdd")) {
                    let raw_status = child_text(node, "status").unwrap_or_default();
                    let capacity = child_text(node, "capacity")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    if raw_status.eq_ignore_ascii_case("notexist")
                        || (capacity == 0 && !raw_status.eq_ignore_ascii_case("ok"))
                    {
                        continue;
                    }
                    let id = child_text(node, "id").unwrap_or_else(|| "?".to_string());
                    let hdd_name = child_text(node, "hddName").unwrap_or_default();
                    let hdd_type = child_text(node, "hddType").unwrap_or_default();
                    let hdd_path = child_text(node, "hddPath").unwrap_or_default();
                    let property = child_text(node, "property").unwrap_or_default();

                    let mapped_status = if raw_status.eq_ignore_ascii_case("ok") {
                        if property.eq_ignore_ascii_case("RW") {
                            "read/write".to_string()
                        } else if property.eq_ignore_ascii_case("RO") {
                            "read".to_string()
                        } else {
                            "read/write".to_string()
                        }
                    } else {
                        raw_status
                    };

                    disks.push(DiskInfo {
                        id: id.clone(),
                        slot: format!("HDD {id}"),
                        model: if hdd_type.is_empty() {
                            hdd_name
                        } else {
                            format!("{hdd_name} ({hdd_type})")
                        },
                        serial: if hdd_path.is_empty() {
                            "-".to_string()
                        } else {
                            hdd_path
                        },
                        size_mb: capacity,
                        status: mapped_status,
                    });
                }
            }
        }

        Ok(NvrFullState {
            info,
            channels,
            disks,
        })
    }

    pub fn fetch_status_snapshot(
        &self,
    ) -> Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String> {
        let ch_xml = self.request("GET", "/ISAPI/System/Video/inputs/channels", None)?;
        let doc = parse_xml(&ch_xml, "Video/inputs/channels")?;
        let mut online_ids = HashSet::new();
        for node in doc
            .descendants()
            .filter(|n| n.has_tag_name("VideoInputChannel"))
        {
            let Some(id) = child_text(node, "id").and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let enabled = child_text(node, "videoInputEnabled")
                .map(|s| !s.eq_ignore_ascii_case("false"))
                .unwrap_or(true);
            let res_desc = child_text(node, "resDesc").unwrap_or_default();
            if is_channel_online(enabled, &res_desc) {
                online_ids.insert(format!("HIK-ANALOG-{id}"));
            }
        }
        Ok((online_ids, HashMap::new()))
    }

    pub fn get_channel_osd(&self, guid: &str) -> Result<ChannelOsdConfig, String> {
        let id = parse_analog_guid(guid)?;
        let path = format!("/ISAPI/System/Video/inputs/channels/{id}/overlays");
        let xml = self.request("GET", &path, None)?;
        let doc = parse_xml(&xml, "overlays")?;

        let mut cfg = ChannelOsdConfig {
            guid: guid.to_string(),
            ..Default::default()
        };
        if let Some(ch_node) = doc
            .descendants()
            .find(|n| n.has_tag_name("channelNameOverlay"))
        {
            cfg.display_name = child_text(ch_node, "enabled")
                .map(|s| s.eq_ignore_ascii_case("true"))
                .unwrap_or(true);
            if let Some(x) = child_text(ch_node, "positionX") {
                cfg.name_x = x;
            }
            if let Some(y) = child_text(ch_node, "positionY") {
                cfg.name_y = y;
            }
        }
        if let Some(dt_node) = doc.descendants().find(|n| n.has_tag_name("DateTimeOverlay")) {
            cfg.display_time = child_text(dt_node, "enabled")
                .map(|s| s.eq_ignore_ascii_case("true"))
                .unwrap_or(true);
            if let Some(x) = child_text(dt_node, "positionX") {
                cfg.time_x = x;
            }
            if let Some(y) = child_text(dt_node, "positionY") {
                cfg.time_y = y;
            }
            if let Some(ds) = child_text(dt_node, "dateStyle") {
                cfg.date_format = ds;
            }
            if let Some(ts) = child_text(dt_node, "timeStyle") {
                cfg.time_format = ts;
            }
        }
        Ok(cfg)
    }

    pub fn set_channel_osd_and_rename(
        &self,
        guid: &str,
        osd: &ChannelOsdConfig,
        new_name: &str,
    ) -> Result<(), String> {
        let id = parse_analog_guid(guid)?;

        // 1. Update channel name
        let ch_path = format!("/ISAPI/System/Video/inputs/channels/{id}");
        let ch_xml = self.request("GET", &ch_path, None)?;
        let escaped_name = xml_escape(new_name.trim());
        let updated_ch_xml = replace_tag_text(&ch_xml, "name", &escaped_name);
        self.request("PUT", &ch_path, Some(&updated_ch_xml))?;

        // 2. Update overlay flags
        let ov_path = format!("/ISAPI/System/Video/inputs/channels/{id}/overlays");
        let ov_xml = self.request("GET", &ov_path, None)?;
        let name_en = if osd.display_name { "true" } else { "false" };
        let time_en = if osd.display_time { "true" } else { "false" };
        let step1 = replace_nested_tag_text(&ov_xml, "channelNameOverlay", "enabled", name_en);
        let step2 = replace_nested_tag_text(&step1, "DateTimeOverlay", "enabled", time_en);
        self.request("PUT", &ov_path, Some(&step2))?;
        Ok(())
    }

    /// Searches recorded video segments on a Hikvision DVR for a given local date (`YYYY-MM-DD`).
    /// NOTE: Hikvision firmware V3.3.4 treats `Z` timestamps in ISAPI search and RTSP playback
    /// directly as local wall-clock time, so no UTC offset conversion is performed.
    pub fn search_recordings(
        &self,
        channel_num: u32,
        date_ymd: &str,
        rtsp_port: u16,
    ) -> Result<PlaybackSearchResult, String> {
        if date_ymd.len() != 10
            || date_ymd.as_bytes().get(4) != Some(&b'-')
            || date_ymd.as_bytes().get(7) != Some(&b'-')
        {
            return Err("Định dạng ngày không hợp lệ (cần YYYY-MM-DD).".to_string());
        }
        let track_id = channel_num * 100 + 1;
        let mut segments = Vec::new();
        let mut pos = 0usize;

        for page in 0..10 {
            let search_body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<CMSearchDescription>
  <searchID>11111111-2222-3333-4444-{page:012}</searchID>
  <trackList><trackID>{track_id}</trackID></trackList>
  <timeSpanList>
    <timeSpan>
      <startTime>{date_ymd}T00:00:00Z</startTime>
      <endTime>{date_ymd}T23:59:59Z</endTime>
    </timeSpan>
  </timeSpanList>
  <maxResults>100</maxResults>
  <searchResultPostion>{pos}</searchResultPostion>
  <metadataList><metadataDescriptor>//recordType.meta.std-cgi.com</metadataDescriptor></metadataList>
</CMSearchDescription>"#
            );
            let xml = self.request("POST", "/ISAPI/ContentMgmt/search", Some(&search_body))?;
            let doc = parse_xml(&xml, "ContentMgmt/search")?;

            let mut page_count = 0usize;
            for item in doc
                .descendants()
                .filter(|n| n.is_element() && n.has_tag_name("searchMatchItem"))
            {
                page_count += 1;
                let span = item.children().find(|n| n.has_tag_name("timeSpan"));
                let start_raw = span
                    .and_then(|s| child_text(s, "startTime"))
                    .unwrap_or_default();
                let end_raw = span
                    .and_then(|s| child_text(s, "endTime"))
                    .unwrap_or_default();

                let (start_sec, start_time_str) =
                    parse_hik_wall_clock(&start_raw, date_ymd, false);
                let (end_sec, end_time_str) = parse_hik_wall_clock(&end_raw, date_ymd, true);

                let meta_desc = item
                    .children()
                    .find(|n| n.has_tag_name("metadataMatches"))
                    .and_then(|m| child_text(m, "metadataDescriptor"))
                    .unwrap_or_default()
                    .to_lowercase();
                let record_type = if meta_desc.contains("motion") {
                    "Chuyển động"
                } else if meta_desc.contains("alarm") {
                    "Báo động"
                } else if meta_desc.contains("manual") {
                    "Thủ công"
                } else if meta_desc.contains("timing") {
                    "Liên tục"
                } else {
                    "Ghi hình"
                }
                .to_string();

                let raw_uri = item
                    .children()
                    .find(|n| n.has_tag_name("mediaSegmentDescriptor"))
                    .and_then(|m| child_text(m, "playbackURI"))
                    .unwrap_or_default()
                    .replace("&amp;", "&");
                let size_bytes = parse_uri_size(&raw_uri);
                let playback_uri = normalize_playback_uri(&raw_uri, &self.host, rtsp_port);

                segments.push(RecordingSegment {
                    start_time_str,
                    end_time_str,
                    start_sec,
                    end_sec: end_sec.max(start_sec),
                    record_type,
                    track_id,
                    size_bytes,
                    playback_uri,
                });
            }

            let status_str = find_text(&doc, "responseStatusStrg").unwrap_or_default();
            if status_str.eq_ignore_ascii_case("MORE") && page_count > 0 {
                pos += page_count;
            } else {
                break;
            }
        }

        segments.sort_by_key(|s| s.start_sec);
        Ok(PlaybackSearchResult {
            date: date_ymd.to_string(),
            segments,
            available_dates: vec![date_ymd.to_string()],
            note: None,
        })
    }

    /// Builds a direct RTSP playback URL for Hikvision using local wall-clock seconds (`0..=86400`).
    pub fn build_playback_rtsp_url(
        host: &str,
        rtsp_port: u16,
        track_id: u32,
        date_ymd: &str,
        start_sec: u32,
        end_sec: u32,
    ) -> String {
        let date_compact = date_ymd.replace('-', "");
        let s = start_sec.min(86399);
        let e = end_sec.max(s + 1).min(86400);
        let s_hms = format!("{:02}{:02}{:02}", s / 3600, (s % 3600) / 60, s % 60);
        let e_hms = if e >= 86400 {
            "235959".to_string()
        } else {
            format!("{:02}{:02}{:02}", e / 3600, (e % 3600) / 60, e % 60)
        };
        format!(
            "rtsp://{host}:{rtsp_port}/Streaming/tracks/{track_id}/?starttime={date_compact}T{s_hms}Z&endtime={date_compact}T{e_hms}Z"
        )
    }
}

fn parse_hik_wall_clock(raw: &str, target_date: &str, is_end: bool) -> (u32, String) {
    // Expected: "2026-12-21T08:10:24Z"
    let s = raw.trim();
    if let Some((date_part, rest)) = s.split_once('T') {
        let hms = rest.trim_end_matches('Z');
        let hms_short = hms.get(..8).unwrap_or(hms);
        if date_part < target_date {
            return (0, "00:00:00".to_string());
        }
        if date_part > target_date {
            return (86399, "23:59:59".to_string());
        }
        let mut parts = hms_short.split(':');
        let h = parts.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let m = parts.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let sec = parts.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        let total = (h * 3600 + m * 60 + sec).min(86400);
        return (total, format!("{h:02}:{m:02}:{sec:02}"));
    }
    if is_end {
        (86399, "23:59:59".to_string())
    } else {
        (0, "00:00:00".to_string())
    }
}

fn parse_uri_size(uri: &str) -> u64 {
    for part in uri.split(&['?', '&'][..]) {
        if let Some(val) = part.strip_prefix("size=") {
            if let Ok(sz) = val.parse::<u64>() {
                return sz;
            }
        }
    }
    0
}

fn normalize_playback_uri(uri: &str, host: &str, rtsp_port: u16) -> String {
    if let Some(rest) = uri.strip_prefix("rtsp://") {
        if let Some((authority, path)) = rest.split_once('/') {
            if !authority.contains(':') {
                return format!("rtsp://{authority}:{rtsp_port}/{path}");
            }
            return uri.to_string();
        }
    }
    format!("rtsp://{host}:{rtsp_port}/Streaming/tracks/101/")
}

fn is_channel_online(enabled: bool, res_desc: &str) -> bool {
    let r = res_desc.trim();
    enabled && !r.is_empty() && !r.eq_ignore_ascii_case("NO VIDEO")
}

fn parse_analog_guid(guid: &str) -> Result<u32, String> {
    guid.strip_prefix("hik-analog-")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| "Hiện chỉ hỗ trợ đổi tên & OSD cho kênh Analog trên Hikvision.".to_string())
}

fn parse_xml<'a>(xml: &'a str, label: &str) -> Result<Document<'a>, String> {
    let cleaned = xml.trim_start_matches('\u{feff}').trim();
    Document::parse(cleaned).map_err(|e| format!("Lỗi phân tích XML từ {label}: {e}"))
}

fn child_text(node: Node, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn find_text(doc: &Document, tag: &str) -> Option<String> {
    doc.descendants()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn replace_tag_text(xml: &str, tag: &str, new_val: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    if let Some(s) = xml.find(&open) {
        let val_start = s + open.len();
        if let Some(rel_end) = xml[val_start..].find(&close) {
            let mut out = String::with_capacity(xml.len() + new_val.len());
            out.push_str(&xml[..val_start]);
            out.push_str(new_val);
            out.push_str(&xml[val_start + rel_end..]);
            return out;
        }
    }
    xml.to_string()
}

fn replace_nested_tag_text(xml: &str, parent_tag: &str, child_tag: &str, new_val: &str) -> String {
    let p_open = format!("<{parent_tag}");
    let p_close = format!("</{parent_tag}>");
    if let Some(ps) = xml.find(&p_open) {
        if let Some(rel_gt) = xml[ps..].find('>') {
            let inner_start = ps + rel_gt + 1;
            if let Some(rel_end) = xml[inner_start..].find(&p_close) {
                let inner_end = inner_start + rel_end;
                let replaced = replace_tag_text(&xml[inner_start..inner_end], child_tag, new_val);
                let mut out = String::with_capacity(xml.len());
                out.push_str(&xml[..inner_start]);
                out.push_str(&replaced);
                out.push_str(&xml[inner_end..]);
                return out;
            }
        }
    }
    xml.to_string()
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let Some(crlf_rel) = data[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&data[pos..pos + crlf_rel]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if chunk_len == 0 {
            break;
        }
        pos += crlf_rel + 2;
        if pos + chunk_len > data.len() {
            out.extend_from_slice(&data[pos..]);
            break;
        }
        out.extend_from_slice(&data[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
    out
}

fn extract_auth_param(header: &str, key: &str) -> Option<String> {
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
    fn test_digest_challenge_parse_and_nc_sequence() {
        let client = IsapiClient::new("192.168.1.100", 80, "admin", "SamplePass#1").unwrap();
        let headers = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest qop=\"auth\", realm=\"DS-7932HGH-SH\", nonce=\"abcdef123456\", opaque=\"xyz\"\r\n";
        let mut ch = IsapiClient::parse_digest_challenge(headers).expect("parse digest");
        assert_eq!(ch.realm, "DS-7932HGH-SH");
        assert_eq!(ch.nonce, "abcdef123456");
        assert_eq!(ch.qop.as_deref(), Some("auth"));
        assert_eq!(ch.opaque.as_deref(), Some("xyz"));
        assert_eq!(ch.nc, 1);

        let h1 = client.format_digest_header(&ch, "GET", "/ISAPI/System/deviceInfo");
        assert!(h1.starts_with("Digest username=\"admin\""));
        assert!(h1.contains("nc=00000001"));
        assert!(h1.contains("qop=auth"));
        assert!(h1.contains("opaque=\"xyz\""));

        ch.nc = ch.nc.wrapping_add(1).max(1);
        let h2 = client.format_digest_header(&ch, "GET", "/ISAPI/System/Video/inputs/channels");
        assert!(h2.contains("nc=00000002"));
        assert_ne!(h1, h2);
    }
}
