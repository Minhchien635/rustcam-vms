use crate::nvr::{PlaybackSearchResult, RecordingSegment};
use crate::nvms::{
    CameraChannel, ChannelOsdConfig, ChannelType, DeviceSystemInfo, DiskInfo, MotionStatus,
    NvrFullState, RecordingStatus,
};
use base64::Engine;
use md5::{Digest, Md5};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Debug, Clone)]
struct CachedDigest {
    realm: String,
    nonce: String,
    qop: Option<String>,
    opaque: Option<String>,
    nc: u32,
}

static DAHUA_DIGEST_CACHE: OnceLock<Mutex<HashMap<String, CachedDigest>>> = OnceLock::new();

pub struct DahuaClient {
    pub host: String,
    pub http_port: u16,
    pub username: String,
    pub password: String,
    basic_auth_header: String,
}

impl DahuaClient {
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

    fn digest_cache_key(&self) -> String {
        format!("{}:{}:{}", self.host.to_lowercase(), self.http_port, self.username)
    }

    fn send_http_get_once(
        &self,
        path: &str,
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

        let host_hdr = if self.http_port == 80 {
            self.host.clone()
        } else {
            addr_str.clone()
        };

        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Authorization: {auth_header}\r\n\
             User-Agent: RustCamVMS/1.0\r\n\
             Connection: close\r\n\r\n"
        );

        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| format!("Lỗi gửi yêu cầu GET {path}: {e}"))?;

        let mut raw_resp = Vec::with_capacity(4096);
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

    pub fn get(&self, path: &str) -> Result<String, String> {
        let cache_key = self.digest_cache_key();
        let cached_hdr = {
            let mtx = DAHUA_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
            let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
            map.get_mut(&cache_key).map(|entry| {
                entry.nc = entry.nc.wrapping_add(1).max(1);
                self.format_digest_header(entry, "GET", path)
            })
        };

        let initial_hdr = cached_hdr.as_deref().unwrap_or(&self.basic_auth_header);
        let (mut status, mut headers, mut resp_body) =
            self.send_http_get_once(path, initial_hdr)?;

        if status == 401 {
            if let Some(challenge) = Self::parse_digest_challenge(&headers) {
                let digest_hdr = self.format_digest_header(&challenge, "GET", path);
                {
                    let mtx = DAHUA_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                    let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
                    map.insert(cache_key, challenge);
                }
                let (s2, h2, b2) = self.send_http_get_once(path, &digest_hdr)?;
                status = s2;
                headers = h2;
                resp_body = b2;
            }
        }

        if !(200..300).contains(&status) {
            let status_line = headers.lines().next().unwrap_or("");
            return Err(format!(
                "Dahua CGI {path} trả về HTTP {status} ({status_line})"
            ));
        }

        Ok(String::from_utf8_lossy(&resp_body).into_owned())
    }

    fn parse_digest_challenge(headers: &str) -> Option<CachedDigest> {
        let challenge = headers.lines().find(|l| {
            let lower = l.to_lowercase();
            lower.starts_with("www-authenticate:") && lower.contains("digest")
        })?;
        let val = challenge.split_once(':')?.1.trim();
        let realm = extract_auth_param(val, "realm")?;
        let nonce = extract_auth_param(val, "nonce")?;
        let qop = extract_auth_param(val, "qop");
        let opaque = extract_auth_param(val, "opaque");
        Some(CachedDigest {
            realm,
            nonce,
            qop,
            opaque,
            nc: 1,
        })
    }

    fn format_digest_header(&self, ch: &CachedDigest, method: &str, uri: &str) -> String {
        let ha1 = md5_hex(&format!("{}:{}:{}", self.username, ch.realm, self.password));
        let ha2 = md5_hex(&format!("{method}:{uri}"));
        let mut hdr = if let Some(ref qop_val) = ch.qop {
            let chosen_qop = qop_val
                .split(',')
                .map(str::trim)
                .find(|q| q.eq_ignore_ascii_case("auth"))
                .unwrap_or("auth");
            let nc = format!("{:08x}", ch.nc.max(1));
            let cnonce = "c0ffee12";
            let response =
                md5_hex(&format!("{ha1}:{}:{nc}:{cnonce}:{chosen_qop}:{ha2}", ch.nonce));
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
        let sys_body = self.get("/cgi-bin/magicBox.cgi?action=getSystemInfo")?;
        let sys_map = kv_to_map(&parse_dahua_kv(&sys_body));
        let recognized = [
            "serialnumber",
            "devicetype",
            "processor",
            "updateserial",
            "type",
            "version",
            "appautostart",
        ]
        .iter()
        .any(|k| sys_map.contains_key(*k));
        if !recognized {
            return Err("Phản hồi không phải chuẩn Dahua/KBVision CGI.".to_string());
        }

        let mut info = DeviceSystemInfo {
            product_model: "Dahua / KBVision".to_string(),
            http_port: self.http_port,
            rtsp_port: 554,
            data_port: 37777,
            user_id: self.username.clone(),
            ..Default::default()
        };
        if let Some(sn) = sys_map.get("serialnumber") {
            info.serial_number = sn.clone();
        }
        if let Some(dt) = sys_map.get("devicetype").or_else(|| sys_map.get("type")) {
            info.product_model = dt.clone();
        }
        if let Some(proc_v) = sys_map.get("processor") {
            info.hardware_version = proc_v.clone();
        }
        if let Some(us) = sys_map.get("updateserial") {
            info.kernel_version = us.clone();
        }

        if let Ok(dt_body) = self.get("/cgi-bin/magicBox.cgi?action=getDeviceType") {
            let map = kv_to_map(&parse_dahua_kv(&dt_body));
            if let Some(t) = map.get("type").filter(|s| !s.is_empty()) {
                info.product_model = t.clone();
            }
        }
        if let Ok(sw_body) = self.get("/cgi-bin/magicBox.cgi?action=getSoftwareVersion") {
            let map = kv_to_map(&parse_dahua_kv(&sw_body));
            if let Some(v) = map.get("version").filter(|s| !s.is_empty()) {
                info.firmware_version = v.clone();
            }
        }

        // RTSP Port
        if let Ok(rtsp_body) = self.get("/cgi-bin/configManager.cgi?action=getConfig&name=RTSP") {
            let map = kv_to_map(&parse_dahua_kv(&rtsp_body));
            if let Some(port) = map
                .get("table.rtsp.port")
                .or_else(|| map.get("port"))
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|p| *p > 0)
            {
                info.rtsp_port = port;
            }
        }
        let rtsp_port = rtsp_port_override.unwrap_or(info.rtsp_port);

        // Channel titles
        let mut titles: BTreeMap<usize, String> = BTreeMap::new();
        if let Ok(title_body) =
            self.get("/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle")
        {
            titles = parse_channel_titles(&title_body);
        }
        if titles.is_empty() {
            let count = self
                .get("/cgi-bin/devVideoInput.cgi?action=getCollect")
                .ok()
                .and_then(|b| {
                    kv_to_map(&parse_dahua_kv(&b))
                        .get("result")
                        .and_then(|s| s.parse::<usize>().ok())
                })
                .filter(|n| *n > 0)
                .unwrap_or(1);
            for i in 0..count {
                titles.insert(i, format!("Camera {:02}", i + 1));
            }
        }

        // Optional sub-stream encode specs
        let encode_specs = self
            .get("/cgi-bin/configManager.cgi?action=getConfig&name=Encode")
            .ok()
            .map(|b| parse_encode_sub_specs(&b))
            .unwrap_or_default();

        // Optional remote IP device info
        let remote_map = self
            .get("/cgi-bin/configManager.cgi?action=getConfig&name=RemoteDevice")
            .ok()
            .map(|b| parse_remote_devices(&b))
            .unwrap_or_default();

        // Optional video-loss status
        let video_loss = self
            .get("/cgi-bin/eventManager.cgi?action=getEventIndexes&code=VideoLoss")
            .ok()
            .map(|b| parse_video_loss_channels(&b))
            .unwrap_or_default();

        // Optional record status
        let rec_map = self
            .get("/cgi-bin/recordManager.cgi?action=getState")
            .ok()
            .map(|b| parse_record_states(&b))
            .unwrap_or_default();

        let mut channels = Vec::with_capacity(titles.len());
        let mut ip_count = 0u32;
        let mut analog_count = 0u32;

        for (idx, name) in titles {
            let ch_num = (idx + 1) as u32;
            let remote = remote_map.get(&idx);
            let chl_type = if remote.is_some() {
                ip_count += 1;
                ChannelType::Ip
            } else {
                analog_count += 1;
                ChannelType::Analog
            };
            let (ip, port, manufacturer) = if let Some((rip, rport, rmfg)) = remote {
                (rip.clone(), *rport, rmfg.clone())
            } else {
                (String::new(), 0, "Dahua".to_string())
            };
            let (sub_codec, sub_res, sub_fps) = encode_specs
                .get(&idx)
                .cloned()
                .unwrap_or_else(|| (String::new(), String::new(), String::new()));
            let rec_status = rec_map
                .get(&idx)
                .cloned()
                .unwrap_or(RecordingStatus::Off);

            channels.push(CameraChannel {
                guid: format!("DAHUA-CH-{ch_num}"),
                channel_num: ch_num,
                name,
                chl_type,
                ip,
                port,
                manufacturer,
                online: !video_loss.contains(&idx),
                recording_status: rec_status,
                motion_status: MotionStatus::NoSupport,
                sub_codec,
                sub_res,
                sub_fps,
                rtsp_main_url: format!(
                    "rtsp://{}:{rtsp_port}/cam/realmonitor?channel={ch_num}&subtype=0",
                    self.host
                ),
                rtsp_sub_url: format!(
                    "rtsp://{}:{rtsp_port}/cam/realmonitor?channel={ch_num}&subtype=1",
                    self.host
                ),
            });
        }

        info.analog_max = analog_count;
        info.ip_max = ip_count;
        info.total_max = channels.len() as u32;

        // Optional HDD info
        let disks = self
            .get("/cgi-bin/storageDevice.cgi?action=getDeviceAllInfo")
            .ok()
            .map(|b| parse_storage_disks(&b))
            .unwrap_or_default();

        Ok(NvrFullState {
            info,
            channels,
            disks,
        })
    }

    pub fn fetch_status_snapshot(
        &self,
    ) -> Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String> {
        let title_body = self.get("/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle")?;
        let titles = parse_channel_titles(&title_body);
        let video_loss = self
            .get("/cgi-bin/eventManager.cgi?action=getEventIndexes&code=VideoLoss")
            .ok()
            .map(|b| parse_video_loss_channels(&b))
            .unwrap_or_default();
        let rec_map = self
            .get("/cgi-bin/recordManager.cgi?action=getState")
            .ok()
            .map(|b| parse_record_states(&b))
            .unwrap_or_default();

        let mut online_ids = HashSet::new();
        let mut statuses = HashMap::new();
        for idx in titles.keys() {
            let guid = format!("DAHUA-CH-{}", idx + 1);
            if !video_loss.contains(idx) {
                online_ids.insert(guid.clone());
            }
            if let Some(rec) = rec_map.get(idx) {
                statuses.insert(guid, (MotionStatus::NoSupport, rec.clone()));
            }
        }
        Ok((online_ids, statuses))
    }

    pub fn get_channel_osd(&self, guid: &str) -> Result<ChannelOsdConfig, String> {
        let ch_num = parse_dahua_guid(guid)?;
        let idx = (ch_num - 1) as usize;
        let mut cfg = ChannelOsdConfig {
            guid: guid.to_string(),
            ..Default::default()
        };

        if let Ok(title_body) =
            self.get("/cgi-bin/configManager.cgi?action=getConfig&name=ChannelTitle")
        {
            let titles = parse_channel_titles(&title_body);
            if let Some(name) = titles.get(&idx) {
                cfg.name = name.clone();
            }
        }
        if let Ok(widget_body) =
            self.get("/cgi-bin/configManager.cgi?action=getConfig&name=VideoWidget")
        {
            let map = kv_to_map(&parse_dahua_kv(&widget_body));
            let name_key = format!("table.videowidget[{idx}].channeltitle.encodeblend");
            let time_key = format!("table.videowidget[{idx}].timetitle.encodeblend");
            if let Some(v) = map.get(&name_key) {
                cfg.display_name = v.eq_ignore_ascii_case("true") || v == "1";
            }
            if let Some(v) = map.get(&time_key) {
                cfg.display_time = v.eq_ignore_ascii_case("true") || v == "1";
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
        let ch_num = parse_dahua_guid(guid)?;
        let idx = ch_num - 1;
        let enc_name = url_encode_component(new_name);
        let name_path = format!(
            "/cgi-bin/configManager.cgi?action=setConfig&ChannelTitle[{idx}].Name={enc_name}"
        );
        self.get(&name_path)?;

        let disp_name = if osd.display_name { "true" } else { "false" };
        let disp_time = if osd.display_time { "true" } else { "false" };
        let widget_path = format!(
            "/cgi-bin/configManager.cgi?action=setConfig&VideoWidget[{idx}].ChannelTitle.EncodeBlend={disp_name}&VideoWidget[{idx}].TimeTitle.EncodeBlend={disp_time}"
        );
        let _ = self.get(&widget_path);
        Ok(())
    }

    pub fn build_playback_rtsp_url(
        host: &str,
        rtsp_port: u16,
        ch_num: u32,
        date_ymd: &str,
        start_sec: u32,
        end_sec: u32,
    ) -> String {
        let ymd_u = date_ymd.trim().replace('-', "_");
        let shms = format_hms_underscore(start_sec.min(86399));
        let ehms = format_hms_underscore(end_sec.max(start_sec.saturating_add(1)).min(86399));
        format!(
            "rtsp://{host}:{rtsp_port}/cam/playback?channel={ch_num}&subtype=0&starttime={ymd_u}_{shms}&endtime={ymd_u}_{ehms}"
        )
    }

    pub fn search_recordings(
        &self,
        ch_num: u32,
        date_ymd: &str,
        rtsp_port: u16,
    ) -> Result<PlaybackSearchResult, String> {
        let create_body = self.get("/cgi-bin/mediaFileFind.cgi?action=factory.create")?;
        let create_map = kv_to_map(&parse_dahua_kv(&create_body));
        let obj_id = create_map
            .get("result")
            .cloned()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Đầu ghi Dahua không trả về object tìm kiếm bản ghi.".to_string())?;

        let start_q = format!("{date_ymd}%2000:00:00");
        let end_q = format!("{date_ymd}%2023:59:59");
        let find_path = format!(
            "/cgi-bin/mediaFileFind.cgi?action=findFile&object={obj_id}&condition.Channel={ch_num}&condition.StartTime={start_q}&condition.EndTime={end_q}&condition.Types[0]=dav"
        );

        let mut segments = Vec::new();
        let find_res = self.get(&find_path);
        if find_res.is_ok() {
            for _page in 0..5 {
                let next_path = format!(
                    "/cgi-bin/mediaFileFind.cgi?action=findNextFile&object={obj_id}&count=100"
                );
                let Ok(page_body) = self.get(&next_path) else {
                    break;
                };
                let (found, mut page_segs) =
                    parse_media_find_page(&page_body, &self.host, rtsp_port, ch_num, date_ymd);
                segments.append(&mut page_segs);
                if found < 100 {
                    break;
                }
            }
        }

        // Always release the finder object on the DVR
        let _ = self.get(&format!(
            "/cgi-bin/mediaFileFind.cgi?action=close&object={obj_id}"
        ));
        let _ = self.get(&format!(
            "/cgi-bin/mediaFileFind.cgi?action=destroy&object={obj_id}"
        ));

        segments.sort_by_key(|s| (s.start_sec, s.end_sec));
        let note = if segments.is_empty() {
            Some(format!("Không tìm thấy bản ghi Dahua/KBVision ngày {date_ymd} (CH{ch_num:02})."))
        } else {
            None
        };

        Ok(PlaybackSearchResult {
            date: date_ymd.to_string(),
            segments,
            available_dates: Vec::new(),
            note,
        })
    }
}

pub fn parse_dahua_kv(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn kv_to_map(pairs: &[(String, String)]) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(pairs.len());
    for (k, v) in pairs {
        map.insert(k.to_lowercase(), v.clone());
    }
    map
}

fn parse_channel_titles(body: &str) -> BTreeMap<usize, String> {
    let mut out = BTreeMap::new();
    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        let Some(rest) = lower
            .strip_prefix("table.channeltitle[")
            .or_else(|| lower.strip_prefix("channeltitle["))
        else {
            continue;
        };
        let Some((idx_s, tail)) = rest.split_once("].") else {
            continue;
        };
        if tail == "name" {
            if let Ok(idx) = idx_s.parse::<usize>() {
                let name = if v.is_empty() {
                    format!("Camera {:02}", idx + 1)
                } else {
                    v
                };
                out.insert(idx, name);
            }
        }
    }
    out
}

fn parse_encode_sub_specs(body: &str) -> HashMap<usize, (String, String, String)> {
    let mut raw: HashMap<usize, (String, String, String, String)> = HashMap::new();
    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        let Some(rest) = lower
            .strip_prefix("table.encode[")
            .or_else(|| lower.strip_prefix("encode["))
        else {
            continue;
        };
        let Some((idx_s, tail)) = rest.split_once("].") else {
            continue;
        };
        let Ok(idx) = idx_s.parse::<usize>() else {
            continue;
        };
        let entry = raw.entry(idx).or_default();
        if tail == "extraformat[0].video.compression" {
            entry.0 = v;
        } else if tail == "extraformat[0].video.width" {
            entry.1 = v;
        } else if tail == "extraformat[0].video.height" {
            entry.2 = v;
        } else if tail == "extraformat[0].video.fps" {
            entry.3 = v;
        }
    }
    raw.into_iter()
        .map(|(idx, (codec, w, h, fps))| {
            let res = if !w.is_empty() && !h.is_empty() {
                format!("{w}x{h}")
            } else {
                String::new()
            };
            (idx, (codec, res, fps))
        })
        .collect()
}

fn parse_remote_devices(body: &str) -> HashMap<usize, (String, u16, String)> {
    let mut enabled: HashMap<usize, bool> = HashMap::new();
    let mut addrs: HashMap<usize, String> = HashMap::new();
    let mut ports: HashMap<usize, u16> = HashMap::new();
    let mut mfgs: HashMap<usize, String> = HashMap::new();
    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        let Some(rest) = lower
            .strip_prefix("table.remotedevice[")
            .or_else(|| lower.strip_prefix("remotedevice["))
        else {
            continue;
        };
        let Some((idx_s, tail)) = rest.split_once("].") else {
            continue;
        };
        let Ok(idx) = idx_s.parse::<usize>() else {
            continue;
        };
        match tail {
            "enable" => {
                enabled.insert(idx, v.eq_ignore_ascii_case("true") || v == "1");
            }
            "address" => {
                if !v.is_empty() {
                    addrs.insert(idx, v);
                }
            }
            "port" => {
                if let Ok(p) = v.parse::<u16>() {
                    ports.insert(idx, p);
                }
            }
            "protocoltype" | "vendor" => {
                if !v.is_empty() {
                    mfgs.insert(idx, v);
                }
            }
            _ => {}
        }
    }
    let mut out = HashMap::new();
    for (idx, ip) in addrs {
        if enabled.get(&idx).copied().unwrap_or(true) {
            let port = ports.get(&idx).copied().unwrap_or(37777);
            let mfg = mfgs
                .get(&idx)
                .cloned()
                .unwrap_or_else(|| "ONVIF".to_string());
            out.insert(idx, (ip, port, mfg));
        }
    }
    out
}

fn parse_video_loss_channels(body: &str) -> HashSet<usize> {
    let mut out = HashSet::new();
    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        if lower.starts_with("channels[") {
            if let Ok(ch) = v.parse::<usize>() {
                out.insert(ch);
            }
        }
    }
    out
}

fn parse_record_states(body: &str) -> HashMap<usize, RecordingStatus> {
    let mut out = HashMap::new();
    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        let idx_opt = lower
            .strip_prefix("status.status[")
            .or_else(|| lower.strip_prefix("state["))
            .and_then(|r| r.split(']').next())
            .and_then(|s| s.parse::<usize>().ok());
        if let Some(idx) = idx_opt {
            let lv = v.to_lowercase();
            let st = if lv == "1"
                || lv.contains("recording")
                || lv.contains("manual")
                || lv.contains("schedule")
                || lv.contains("alarm")
            {
                RecordingStatus::Recording
            } else {
                RecordingStatus::Off
            };
            out.insert(idx, st);
        }
    }
    out
}

fn parse_storage_disks(body: &str) -> Vec<DiskInfo> {
    let mut paths: BTreeMap<usize, String> = BTreeMap::new();
    let mut sizes: HashMap<usize, u64> = HashMap::new();
    let mut states: HashMap<usize, String> = HashMap::new();

    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        let Some(rest) = lower
            .strip_prefix("list.info[")
            .or_else(|| lower.strip_prefix("info["))
        else {
            continue;
        };
        let Some((idx_s, tail)) = rest.split_once("].") else {
            continue;
        };
        let Ok(idx) = idx_s.parse::<usize>() else {
            continue;
        };
        if tail == "path" || tail == "detail[0].path" {
            paths.entry(idx).or_insert(v);
        } else if tail == "detail[0].totalbytes" || tail == "totalbytes" {
            if let Ok(b) = v.parse::<u64>() {
                sizes.insert(idx, b / (1024 * 1024));
            }
        } else if tail == "detail[0].status" || tail == "state" || tail == "status" {
            states.insert(idx, v);
        }
    }

    let mut out = Vec::new();
    for (idx, path) in paths {
        let raw_st = states.get(&idx).map(|s| s.to_lowercase()).unwrap_or_default();
        let mapped = if raw_st.contains("err") || raw_st.contains("fault") || raw_st.contains("bad")
        {
            "bad".to_string()
        } else {
            "read/write".to_string()
        };
        out.push(DiskInfo {
            id: format!("{idx}"),
            slot: format!("HDD {}", idx + 1),
            model: "Dahua HDD".to_string(),
            serial: path,
            size_mb: sizes.get(&idx).copied().unwrap_or(0),
            status: mapped,
        });
    }
    out
}

fn parse_media_find_page(
    body: &str,
    host: &str,
    rtsp_port: u16,
    ch_num: u32,
    date_ymd: &str,
) -> (usize, Vec<RecordingSegment>) {
    let mut found = 0usize;
    let mut starts: BTreeMap<usize, String> = BTreeMap::new();
    let mut ends: HashMap<usize, String> = HashMap::new();
    let mut sizes: HashMap<usize, u64> = HashMap::new();
    let mut types: HashMap<usize, String> = HashMap::new();

    for (k, v) in parse_dahua_kv(body) {
        let lower = k.to_lowercase();
        if lower == "found" {
            found = v.parse::<usize>().unwrap_or(0);
            continue;
        }
        let Some(rest) = lower.strip_prefix("items[") else {
            continue;
        };
        let Some((idx_s, tail)) = rest.split_once("].") else {
            continue;
        };
        let Ok(idx) = idx_s.parse::<usize>() else {
            continue;
        };
        match tail {
            "starttime" => {
                starts.insert(idx, v);
            }
            "endtime" => {
                ends.insert(idx, v);
            }
            "length" => {
                if let Ok(b) = v.parse::<u64>() {
                    sizes.insert(idx, b);
                }
            }
            "type" | "flags[0]" => {
                types.insert(idx, v);
            }
            _ => {}
        }
    }

    let mut segs = Vec::new();
    for (idx, start_raw) in starts {
        let end_raw = ends.get(&idx).cloned().unwrap_or_else(|| start_raw.clone());
        let start_hms = extract_hms(&start_raw);
        let end_hms = extract_hms(&end_raw);
        let start_sec = parse_hms_sec(&start_hms).unwrap_or(0);
        let end_sec = parse_hms_sec(&end_hms).unwrap_or(start_sec.saturating_add(60));
        let playback_uri =
            DahuaClient::build_playback_rtsp_url(host, rtsp_port, ch_num, date_ymd, start_sec, end_sec);
        segs.push(RecordingSegment {
            start_time_str: start_hms,
            end_time_str: end_hms,
            start_sec,
            end_sec,
            record_type: types.get(&idx).cloned().unwrap_or_else(|| "DAV".to_string()),
            track_id: ch_num,
            size_bytes: sizes.get(&idx).copied().unwrap_or(0),
            playback_uri,
        });
    }
    (found, segs)
}

fn parse_dahua_guid(guid: &str) -> Result<u32, String> {
    guid.trim()
        .strip_prefix("DAHUA-CH-")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("Mã kênh Dahua không hợp lệ: {guid}"))
}

fn format_hms_underscore(sec: u32) -> String {
    let s = sec.min(86399);
    format!("{:02}_{:02}_{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn extract_hms(dt: &str) -> String {
    let part = dt.split([' ', 'T']).nth(1).unwrap_or(dt);
    let clean = part.trim_end_matches('Z');
    if clean.len() >= 8 {
        clean[..8].to_string()
    } else {
        clean.to_string()
    }
}

fn parse_hms_sec(hms: &str) -> Option<u32> {
    let mut it = hms.split(':');
    let h: u32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let s: u32 = it.next()?.parse().ok()?;
    Some((h * 3600 + m * 60 + s).min(86400))
}

fn url_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
    fn test_parse_dahua_titles_and_video_loss() {
        let titles_body = "table.ChannelTitle[0].Name=Cổng trước\r\ntable.ChannelTitle[1].Name=Sân sau\r\ntable.ChannelTitle[2].Name=\r\n";
        let titles = parse_channel_titles(titles_body);
        assert_eq!(titles.len(), 3);
        assert_eq!(titles.get(&0).map(String::as_str), Some("Cổng trước"));
        assert_eq!(titles.get(&2).map(String::as_str), Some("Camera 03"));

        let loss_body = "channels[0]=1\r\nchannels[1]=2\r\n";
        let loss = parse_video_loss_channels(loss_body);
        assert!(!loss.contains(&0));
        assert!(loss.contains(&1));
        assert!(loss.contains(&2));
    }

    #[test]
    fn test_dahua_url_encode_and_playback_url() {
        assert_eq!(url_encode_component("Cổng A"), "C%E1%BB%95ng%20A");
        let url = DahuaClient::build_playback_rtsp_url(
            "192.168.1.102",
            554,
            2,
            "2026-12-21",
            3661,
            7200,
        );
        assert_eq!(
            url,
            "rtsp://192.168.1.102:554/cam/playback?channel=2&subtype=0&starttime=2026_12_21_01_01_01&endtime=2026_12_21_02_00_00"
        );
    }
}
