use crate::nvr::{PlaybackSearchResult, RecordingSegment};
use crate::nvms::{
    CameraChannel, ChannelType, DeviceSystemInfo, MotionStatus, NvrFullState, RecordingStatus,
};
use base64::Engine;
use md5::{Digest, Md5};
use roxmltree::{Document, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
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

static ONVIF_DIGEST_CACHE: OnceLock<Mutex<HashMap<String, CachedDigest>>> = OnceLock::new();
static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct OnvifClient {
    pub host: String,
    pub http_port: u16,
    pub device_path: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone)]
struct OnvifProfile {
    token: String,
    name: String,
    source_token: String,
    encoding: String,
    width: u32,
    height: u32,
    fps: String,
}

impl OnvifClient {
    pub fn new(
        host: &str,
        http_port: u16,
        web_url: &str,
        username: &str,
        password: &str,
    ) -> Result<Self, String> {
        let lower = web_url.to_lowercase();
        let device_path = if let Some(idx) = lower.find("/onvif/") {
            let p = web_url[idx..]
                .split(['?', '#'])
                .next()
                .unwrap_or("/onvif/device_service")
                .trim();
            if p.len() > "/onvif/".len() {
                p.to_string()
            } else {
                "/onvif/device_service".to_string()
            }
        } else {
            "/onvif/device_service".to_string()
        };

        Ok(Self {
            host: host.trim().to_string(),
            http_port,
            device_path,
            username: username.to_string(),
            password: password.to_string(),
        })
    }

    fn digest_cache_key(&self, port: u16) -> String {
        format!("{}:{port}:{}", self.host.to_lowercase(), self.username)
    }

    fn send_soap_once(
        &self,
        port: u16,
        path: &str,
        soap_action: &str,
        envelope: &str,
        auth_header: Option<&str>,
    ) -> Result<(u16, String, Vec<u8>), String> {
        let addr_str = format!("{}:{port}", self.host);
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Không phân giải được địa chỉ {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("Không tìm thấy IP cho {addr_str}"))?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(4))
            .map_err(|e| format!("Lỗi kết nối ONVIF tới http://{addr_str}{path}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(8)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let host_hdr = if port == 80 {
            self.host.clone()
        } else {
            addr_str.clone()
        };

        let body_bytes = envelope.as_bytes();
        let mut req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {host_hdr}\r\n\
             Content-Type: application/soap+xml; charset=utf-8; action=\"{soap_action}\"\r\n\
             Content-Length: {}\r\n\
             User-Agent: RustCamVMS/1.0\r\n",
            body_bytes.len()
        );
        if let Some(auth) = auth_header {
            req.push_str(&format!("Authorization: {auth}\r\n"));
        }
        req.push_str("Connection: close\r\n\r\n");

        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.write_all(body_bytes))
            .and_then(|_| stream.flush())
            .map_err(|e| format!("Lỗi gửi yêu cầu ONVIF {path}: {e}"))?;

        let mut raw_resp = Vec::with_capacity(4096);
        stream
            .read_to_end(&mut raw_resp)
            .map_err(|e| format!("Lỗi đọc phản hồi ONVIF {path}: {e}"))?;

        let header_end = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| {
                format!(
                    "Phản hồi ONVIF không hợp lệ từ {path} ({} bytes)",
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

    fn soap_request(
        &self,
        port: u16,
        path: &str,
        soap_action: &str,
        body_xml: &str,
    ) -> Result<String, String> {
        let envelope = build_soap_envelope(&self.username, &self.password, body_xml);
        let cache_key = self.digest_cache_key(port);

        let cached_auth = if !self.username.is_empty() {
            let mtx = ONVIF_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
            let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
            map.get_mut(&cache_key).map(|entry| {
                entry.nc = entry.nc.wrapping_add(1).max(1);
                self.format_digest_header(entry, "POST", path)
            })
        } else {
            None
        };

        let (mut status, mut headers, mut resp_body) = self.send_soap_once(
            port,
            path,
            soap_action,
            &envelope,
            cached_auth.as_deref(),
        )?;

        if status == 401 && !self.username.is_empty() {
            if let Some(ch) = parse_http_digest_challenge(&headers) {
                let hdr = self.format_digest_header(&ch, "POST", path);
                {
                    let mtx = ONVIF_DIGEST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
                    let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
                    map.insert(cache_key, ch);
                }
                let (s2, h2, b2) =
                    self.send_soap_once(port, path, soap_action, &envelope, Some(&hdr))?;
                status = s2;
                headers = h2;
                resp_body = b2;
            } else {
                let b64 = base64::engine::general_purpose::STANDARD
                    .encode(format!("{}:{}", self.username, self.password).as_bytes());
                let basic = format!("Basic {b64}");
                let (s2, h2, b2) =
                    self.send_soap_once(port, path, soap_action, &envelope, Some(&basic))?;
                status = s2;
                headers = h2;
                resp_body = b2;
            }
        }

        let xml = String::from_utf8_lossy(&resp_body).into_owned();
        if status == 401 {
            return Err("ONVIF từ chối đăng nhập (HTTP 401). Kiểm tra tài khoản/mật khẩu.".to_string());
        }
        if !(200..300).contains(&status) {
            if let Some(fault) = parse_soap_fault(&xml) {
                return Err(format!("ONVIF lỗi: {fault}"));
            }
            let status_line = headers.lines().next().unwrap_or("");
            return Err(format!("ONVIF {path} trả về HTTP {status} ({status_line})"));
        }
        if let Some(fault) = parse_soap_fault(&xml) {
            return Err(format!("ONVIF lỗi: {fault}"));
        }
        Ok(xml)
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
            let cnonce = "0a1b2c3d";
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

    fn get_capabilities_endpoints(
        &self,
    ) -> (Option<(u16, String)>, Option<(u16, String)>, Option<(u16, String)>) {
        let body = r#"<tds:GetCapabilities xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Category>All</tds:Category></tds:GetCapabilities>"#;
        let Ok(xml) = self.soap_request(
            self.http_port,
            &self.device_path,
            "http://www.onvif.org/ver10/device/wsdl/GetCapabilities",
            body,
        ) else {
            return (None, None, None);
        };
        let Ok(doc) = Document::parse(&xml) else {
            return (None, None, None);
        };
        let root = doc.root_element();
        let media = find_descendant_local(root, "Media")
            .and_then(|m| find_child_local_text(m, "XAddr"))
            .map(|x| extract_xaddr_endpoint(&x, self.http_port));
        let search = find_descendant_local(root, "Search")
            .and_then(|m| find_child_local_text(m, "XAddr"))
            .map(|x| extract_xaddr_endpoint(&x, self.http_port));
        let replay = find_descendant_local(root, "Replay")
            .and_then(|m| find_child_local_text(m, "XAddr"))
            .map(|x| extract_xaddr_endpoint(&x, self.http_port));
        (media, search, replay)
    }

    pub fn fetch_full_state(&self, rtsp_port_override: Option<u16>) -> Result<NvrFullState, String> {
        let dev_xml = self.soap_request(
            self.http_port,
            &self.device_path,
            "http://www.onvif.org/ver10/device/wsdl/GetDeviceInformation",
            r#"<tds:GetDeviceInformation xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        )?;
        let dev_doc = Document::parse(&dev_xml)
            .map_err(|e| format!("Lỗi phân tích XML GetDeviceInformation: {e}"))?;
        let dev_root = dev_doc.root_element();
        let manufacturer = find_descendant_local_text(dev_root, "Manufacturer")
            .unwrap_or_else(|| "ONVIF".to_string());
        let model = find_descendant_local_text(dev_root, "Model")
            .unwrap_or_else(|| "ONVIF Device".to_string());
        let fw = find_descendant_local_text(dev_root, "FirmwareVersion").unwrap_or_default();
        let sn = find_descendant_local_text(dev_root, "SerialNumber").unwrap_or_default();
        let hw = find_descendant_local_text(dev_root, "HardwareId").unwrap_or_default();

        let (media_ep_opt, _, _) = self.get_capabilities_endpoints();
        let media_ep = media_ep_opt.unwrap_or((self.http_port, "/onvif/media_service".to_string()));

        let prof_xml = self
            .soap_request(
                media_ep.0,
                &media_ep.1,
                "http://www.onvif.org/ver10/media/wsdl/GetProfiles",
                r#"<trt:GetProfiles xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
            )
            .or_else(|_| {
                self.soap_request(
                    self.http_port,
                    "/onvif/Media",
                    "http://www.onvif.org/ver10/media/wsdl/GetProfiles",
                    r#"<trt:GetProfiles xmlns:trt="http://www.onvif.org/ver10/media/wsdl"/>"#,
                )
            })?;

        let grouped = parse_onvif_profiles_grouped(&prof_xml)?;
        if grouped.is_empty() {
            return Err("Thiết bị ONVIF không trả về profile video nào.".to_string());
        }

        let mut discovered_rtsp_port = rtsp_port_override.unwrap_or(554);
        let mut channels = Vec::with_capacity(grouped.len());

        for (idx, group) in grouped.into_iter().enumerate() {
            let main_p = &group[0];
            let sub_p = if group.len() > 1 {
                &group[group.len() - 1]
            } else {
                main_p
            };

            let main_raw = self.get_stream_uri(media_ep.0, &media_ep.1, &main_p.token)?;
            let (main_url, port_m) =
                normalize_rtsp_uri(&main_raw, &self.host, rtsp_port_override);
            if idx == 0 {
                discovered_rtsp_port = port_m;
            }

            let sub_url = if sub_p.token != main_p.token {
                match self.get_stream_uri(media_ep.0, &media_ep.1, &sub_p.token) {
                    Ok(sub_raw) => normalize_rtsp_uri(&sub_raw, &self.host, rtsp_port_override).0,
                    Err(_) => main_url.clone(),
                }
            } else {
                main_url.clone()
            };

            let sub_res = if sub_p.width > 0 && sub_p.height > 0 {
                format!("{}x{}", sub_p.width, sub_p.height)
            } else {
                String::new()
            };
            let display_name = if !main_p.name.trim().is_empty() {
                main_p.name.clone()
            } else {
                format!("ONVIF Camera {:02}", idx + 1)
            };

            channels.push(CameraChannel {
                guid: format!("ONVIF-{}", main_p.token),
                channel_num: (idx + 1) as u32,
                name: display_name,
                chl_type: ChannelType::Ip,
                ip: self.host.clone(),
                port: self.http_port,
                manufacturer: manufacturer.clone(),
                online: true,
                recording_status: RecordingStatus::Off,
                motion_status: MotionStatus::NoSupport,
                sub_codec: sub_p.encoding.clone(),
                sub_res,
                sub_fps: sub_p.fps.clone(),
                rtsp_main_url: main_url,
                rtsp_sub_url: sub_url,
            });
        }

        let info = DeviceSystemInfo {
            product_model: if model.contains(&manufacturer) {
                model
            } else {
                format!("{manufacturer} {model}")
            },
            serial_number: sn,
            firmware_version: fw,
            hardware_version: hw,
            kernel_version: "ONVIF Profile S".to_string(),
            video_type: "IP".to_string(),
            http_port: self.http_port,
            rtsp_port: discovered_rtsp_port,
            data_port: self.http_port,
            analog_max: 0,
            ip_max: channels.len() as u32,
            total_max: channels.len() as u32,
            user_id: self.username.clone(),
            ..Default::default()
        };

        Ok(NvrFullState {
            info,
            channels,
            disks: Vec::new(),
        })
    }

    fn get_stream_uri(&self, port: u16, path: &str, profile_token: &str) -> Result<String, String> {
        let body = format!(
            r#"<trt:GetStreamUri xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup><trt:ProfileToken>{}</trt:ProfileToken></trt:GetStreamUri>"#,
            xml_escape(profile_token)
        );
        let xml = self.soap_request(
            port,
            path,
            "http://www.onvif.org/ver10/media/wsdl/GetStreamUri",
            &body,
        )?;
        let doc = Document::parse(&xml)
            .map_err(|e| format!("Lỗi phân tích XML GetStreamUri: {e}"))?;
        find_descendant_local_text(doc.root_element(), "Uri")
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| format!("ONVIF không trả về RTSP Uri cho profile {profile_token}."))
    }

    pub fn fetch_status_snapshot(
        &self,
    ) -> Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String> {
        let _ = self.soap_request(
            self.http_port,
            &self.device_path,
            "http://www.onvif.org/ver10/device/wsdl/GetSystemDateAndTime",
            r#"<tds:GetSystemDateAndTime xmlns:tds="http://www.onvif.org/ver10/device/wsdl"/>"#,
        )?;
        Ok((HashSet::new(), HashMap::new()))
    }

    pub fn search_recordings(
        &self,
        ch_num: u32,
        date_ymd: &str,
        rtsp_port_override: Option<u16>,
    ) -> Result<PlaybackSearchResult, String> {
        let (_, search_ep_opt, replay_ep_opt) = self.get_capabilities_endpoints();
        let (Some(search_ep), Some(replay_ep)) = (search_ep_opt, replay_ep_opt) else {
            return Ok(PlaybackSearchResult {
                date: date_ymd.to_string(),
                segments: Vec::new(),
                available_dates: Vec::new(),
                note: Some(
                    "Thiết bị ONVIF này hỗ trợ Profile S (xem trực tiếp). Chưa phát hiện dịch vụ xem lại Profile G — vui lòng nhấn 'Mở Web Đầu ghi' hoặc xem file MP4 đã ghi ở tab 'Ảnh & Video'."
                        .to_string(),
                ),
            });
        };

        let find_body = format!(
            r#"<tse:FindRecordings xmlns:tse="http://www.onvif.org/ver10/search/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><tse:Scope><tt:IncludedSources/><tt:RecordingInformationFilter/></tse:Scope><tse:MaxMatches>50</tse:MaxMatches><tse:KeepAliveTime>PT30S</tse:KeepAliveTime></tse:FindRecordings>"#
        );
        let Ok(find_xml) = self.soap_request(
            search_ep.0,
            &search_ep.1,
            "http://www.onvif.org/ver10/search/wsdl/FindRecordings",
            &find_body,
        ) else {
            return Ok(PlaybackSearchResult {
                date: date_ymd.to_string(),
                segments: Vec::new(),
                available_dates: Vec::new(),
                note: Some(
                    "Không truy vấn được dịch vụ xem lại ONVIF Profile G — vui lòng nhấn 'Mở Web Đầu ghi'."
                        .to_string(),
                ),
            });
        };

        let search_token = Document::parse(&find_xml)
            .ok()
            .and_then(|d| find_descendant_local_text(d.root_element(), "SearchToken"));
        let Some(token) = search_token else {
            return Ok(PlaybackSearchResult {
                date: date_ymd.to_string(),
                segments: Vec::new(),
                available_dates: Vec::new(),
                note: Some(format!("Không tìm thấy bản ghi ONVIF ngày {date_ymd}.")),
            });
        };

        let res_body = format!(
            r#"<tse:GetRecordingSearchResults xmlns:tse="http://www.onvif.org/ver10/search/wsdl"><tse:SearchToken>{}</tse:SearchToken><tse:MaxResults>50</tse:MaxResults><tse:WaitTime>PT5S</tse:WaitTime></tse:GetRecordingSearchResults>"#,
            xml_escape(&token)
        );
        let mut segments = Vec::new();
        if let Ok(res_xml) = self.soap_request(
            search_ep.0,
            &search_ep.1,
            "http://www.onvif.org/ver10/search/wsdl/GetRecordingSearchResults",
            &res_body,
        ) {
            if let Ok(doc) = Document::parse(&res_xml) {
                for node in doc
                    .root_element()
                    .descendants()
                    .filter(|n| n.tag_name().name().eq_ignore_ascii_case("RecordingInformation"))
                {
                    let Some(rec_token) = find_child_local_text(node, "RecordingToken") else {
                        continue;
                    };
                    let earliest = find_child_local_text(node, "EarliestRecording")
                        .unwrap_or_else(|| format!("{date_ymd}T00:00:00Z"));
                    let latest = find_child_local_text(node, "LatestRecording")
                        .unwrap_or_else(|| format!("{date_ymd}T23:59:59Z"));
                    let replay_body = format!(
                        r#"<trp:GetReplayUri xmlns:trp="http://www.onvif.org/ver10/replay/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><trp:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream><tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trp:StreamSetup><trp:RecordingToken>{}</trp:RecordingToken></trp:GetReplayUri>"#,
                        xml_escape(&rec_token)
                    );
                    let playback_uri = self
                        .soap_request(
                            replay_ep.0,
                            &replay_ep.1,
                            "http://www.onvif.org/ver10/replay/wsdl/GetReplayUri",
                            &replay_body,
                        )
                        .ok()
                        .and_then(|rx| {
                            let rd = Document::parse(&rx).ok()?;
                            find_descendant_local_text(rd.root_element(), "Uri")
                        })
                        .map(|u| normalize_rtsp_uri(&u, &self.host, rtsp_port_override).0)
                        .unwrap_or_default();

                    let s_hms = extract_hms(&earliest);
                    let e_hms = extract_hms(&latest);
                    let s_sec = parse_hms_sec(&s_hms).unwrap_or(0);
                    let e_sec = parse_hms_sec(&e_hms).unwrap_or(86399);
                    segments.push(RecordingSegment {
                        start_time_str: s_hms,
                        end_time_str: e_hms,
                        start_sec: s_sec,
                        end_sec: e_sec,
                        record_type: "ONVIF".to_string(),
                        track_id: ch_num,
                        size_bytes: 0,
                        playback_uri,
                    });
                }
            }
        }

        let note = if segments.is_empty() {
            Some(format!("Không tìm thấy bản ghi ONVIF Profile G ngày {date_ymd}."))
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

fn build_soap_envelope(username: &str, password: &str, body_xml: &str) -> String {
    let header = if !username.is_empty() {
        let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
        let now = chrono::Utc::now();
        let created = now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let nonce_seed = format!("{seq}:{}:{username}", now.timestamp_nanos_opt().unwrap_or(0));
        let nonce_raw = &sha1_digest(&[nonce_seed.as_bytes()])[..16];
        let nonce_b64 = base64::engine::general_purpose::STANDARD.encode(nonce_raw);
        let digest_b64 = build_wsse_password_digest(nonce_raw, &created, password);
        format!(
            r#"<s:Header><Security s:mustUnderstand="1" xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd"><UsernameToken><Username>{}</Username><Password Type="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest">{digest_b64}</Password><Nonce EncodingType="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary">{nonce_b64}</Nonce><Created xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd">{created}</Created></UsernameToken></Security></s:Header>"#,
            xml_escape(username)
        )
    } else {
        String::new()
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope">{header}<s:Body>{body_xml}</s:Body></s:Envelope>"#
    )
}

fn build_wsse_password_digest(nonce_raw: &[u8], created: &str, password: &str) -> String {
    let digest = sha1_digest(&[nonce_raw, created.as_bytes(), password.as_bytes()]);
    base64::engine::general_purpose::STANDARD.encode(digest)
}

/// Pure-Rust FIPS 180-4 SHA-1 (zero external crates; used solely for ONVIF WS-UsernameToken).
fn sha1_digest(parts: &[&[u8]]) -> [u8; 20] {
    let mut data = Vec::new();
    for p in parts {
        data.extend_from_slice(p);
    }
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0x00);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let mut w = [0u32; 80];
    for chunk in data.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn parse_onvif_profiles_grouped(xml: &str) -> Result<Vec<Vec<OnvifProfile>>, String> {
    let doc = Document::parse(xml).map_err(|e| format!("Lỗi phân tích XML GetProfiles: {e}"))?;
    let mut order: Vec<String> = Vec::new();
    let mut groups: BTreeMap<String, Vec<OnvifProfile>> = BTreeMap::new();

    for node in doc
        .root_element()
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("Profiles"))
    {
        let token = node
            .attribute("token")
            .unwrap_or("")
            .trim()
            .to_string();
        if token.is_empty() {
            continue;
        }
        let name = find_child_local_text(node, "Name").unwrap_or_else(|| token.clone());
        let src_token = find_child_local(node, "VideoSourceConfiguration")
            .and_then(|vsc| find_child_local_text(vsc, "SourceToken"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| token.clone());

        let (mut encoding, mut width, mut height, mut fps) =
            (String::new(), 0u32, 0u32, String::new());
        if let Some(vec_node) = find_child_local(node, "VideoEncoderConfiguration") {
            encoding = find_child_local_text(vec_node, "Encoding").unwrap_or_default();
            if let Some(res_node) = find_child_local(vec_node, "Resolution") {
                width = find_child_local_text(res_node, "Width")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                height = find_child_local_text(res_node, "Height")
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
            }
            if let Some(rc_node) = find_child_local(vec_node, "RateControl") {
                fps = find_child_local_text(rc_node, "FrameRateLimit").unwrap_or_default();
            }
        }

        if !groups.contains_key(&src_token) {
            order.push(src_token.clone());
        }
        groups.entry(src_token).or_default().push(OnvifProfile {
            token,
            name,
            source_token: String::new(),
            encoding,
            width,
            height,
            fps,
        });
    }

    let mut result = Vec::with_capacity(order.len());
    for key in order {
        if let Some(mut list) = groups.remove(&key) {
            list.sort_by(|a, b| {
                let area_a = a.width.saturating_mul(a.height);
                let area_b = b.width.saturating_mul(b.height);
                area_b.cmp(&area_a)
            });
            for p in &mut list {
                p.source_token = key.clone();
            }
            result.push(list);
        }
    }
    Ok(result)
}

fn extract_xaddr_endpoint(xaddr: &str, default_port: u16) -> (u16, String) {
    let rest = xaddr
        .trim()
        .strip_prefix("https://")
        .or_else(|| xaddr.trim().strip_prefix("http://"))
        .unwrap_or(xaddr.trim());
    let (authority, path_raw) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/onvif/media_service"),
    };
    let port = authority
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or(default_port);
    let path = path_raw.split(['?', '#']).next().unwrap_or(path_raw).to_string();
    (port, path)
}

/// Normalizes an ONVIF RTSP URI to use `target_host` (NAT-safe), strips inline `user:pass@`,
/// and applies `rtsp_port_override` if configured.
fn normalize_rtsp_uri(raw: &str, target_host: &str, rtsp_port_override: Option<u16>) -> (String, u16) {
    let trimmed = raw.trim();
    let without_scheme = trimmed
        .strip_prefix("rtsp://")
        .or_else(|| trimmed.strip_prefix("RTSP://"))
        .unwrap_or(trimmed);
    let (authority, tail) = match without_scheme.find('/') {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let orig_port = host_port
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or(554);
    let port = rtsp_port_override.unwrap_or(orig_port);
    (format!("rtsp://{target_host}:{port}{tail}"), port)
}

fn find_child_local<'a>(node: Node<'a, 'a>, local: &str) -> Option<Node<'a, 'a>> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(local))
}

fn find_child_local_text(node: Node<'_, '_>, local: &str) -> Option<String> {
    find_child_local(node, local)
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn find_descendant_local<'a>(node: Node<'a, 'a>, local: &str) -> Option<Node<'a, 'a>> {
    node.descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(local))
}

fn find_descendant_local_text(node: Node<'_, '_>, local: &str) -> Option<String> {
    find_descendant_local(node, local)
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn parse_soap_fault(xml: &str) -> Option<String> {
    let doc = Document::parse(xml).ok()?;
    let fault = find_descendant_local(doc.root_element(), "Fault")?;
    let text = find_descendant_local_text(fault, "Text")
        .or_else(|| find_descendant_local_text(fault, "Reason"))
        .or_else(|| find_descendant_local_text(fault, "faultstring"))
        .unwrap_or_else(|| "SOAP Fault".to_string());
    Some(text)
}

fn parse_http_digest_challenge(headers: &str) -> Option<CachedDigest> {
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

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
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

    fn to_hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    #[test]
    fn test_sha1_fips_vectors_and_wsse_password_digest() {
        assert_eq!(
            to_hex(&sha1_digest(&[b"abc"])),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            to_hex(&sha1_digest(&[
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            ])),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // OASIS WS-UsernameToken PasswordDigest test vector
        let nonce = base64::engine::general_purpose::STANDARD
            .decode("LKqI6G/AikKCQrN0zqZFlg==")
            .unwrap();
        let digest = build_wsse_password_digest(&nonce, "2010-09-16T07:50:45Z", "userpassword");
        assert_eq!(digest, "tuOSpGlFlIXsozq4HFNeeGeFLEI=");
    }

    #[test]
    fn test_parse_onvif_profiles_grouping_and_uri_rewrite() {
        let xml = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
            <s:Body><trt:GetProfilesResponse>
                <trt:Profiles token="p1_sub"><tt:Name>Gate Sub</tt:Name><tt:VideoSourceConfiguration><tt:SourceToken>src1</tt:SourceToken></tt:VideoSourceConfiguration><tt:VideoEncoderConfiguration><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>360</tt:Height></tt:Resolution><tt:RateControl><tt:FrameRateLimit>15</tt:FrameRateLimit></tt:RateControl></tt:VideoEncoderConfiguration></trt:Profiles>
                <trt:Profiles token="p1_main"><tt:Name>Gate Main</tt:Name><tt:VideoSourceConfiguration><tt:SourceToken>src1</tt:SourceToken></tt:VideoSourceConfiguration><tt:VideoEncoderConfiguration><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>1920</tt:Width><tt:Height>1080</tt:Height></tt:Resolution><tt:RateControl><tt:FrameRateLimit>25</tt:FrameRateLimit></tt:RateControl></tt:VideoEncoderConfiguration></trt:Profiles>
            </trt:GetProfilesResponse></s:Body>
        </s:Envelope>"#;
        let groups = parse_onvif_profiles_grouped(xml).expect("parse profiles");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
        assert_eq!(groups[0][0].token, "p1_main");
        assert_eq!(groups[0][1].token, "p1_sub");
        assert_eq!(groups[0][1].width, 640);

        let (uri, port) = normalize_rtsp_uri(
            "rtsp://admin:pass@10.0.0.99:554/stream1?token=abc",
            "192.168.1.103",
            None,
        );
        assert_eq!(uri, "rtsp://192.168.1.103:554/stream1?token=abc");
        assert_eq!(port, 554);

        let (uri2, port2) = normalize_rtsp_uri(
            "rtsp://10.0.0.99:554/stream1",
            "192.168.1.103",
            Some(8554),
        );
        assert_eq!(uri2, "rtsp://192.168.1.103:8554/stream1");
        assert_eq!(port2, 8554);
    }
}
