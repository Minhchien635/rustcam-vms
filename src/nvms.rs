use base64::Engine;
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const EMPTY_REQUEST_XML: &str = r#"<?xml version="1.0" encoding="utf-8" ?><request version="1.0" systemType="NVMS-9000" clientType="WEB"/>"#;
const REQUEST_HEADER: &str =
    r#"<?xml version="1.0" encoding="utf-8" ?><request version="1.0" systemType="NVMS-9000" clientType="WEB">"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSystemInfo {
    pub product_model: String,
    pub serial_number: String,
    pub firmware_version: String,
    pub hardware_version: String,
    pub kernel_version: String,
    pub video_type: String,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub data_port: u16,
    pub analog_max: u32,
    pub ip_max: u32,
    pub total_max: u32,
    pub bandwidth_mb: u32,
    pub used_bandwidth_kb: u32,
    pub support_talk: bool,
    pub audio_in_num: u32,
    pub user_id: String,
}

impl Default for DeviceSystemInfo {
    fn default() -> Self {
        Self {
            product_model: "DVR".to_string(),
            serial_number: String::new(),
            firmware_version: String::new(),
            hardware_version: String::new(),
            kernel_version: String::new(),
            video_type: "PAL".to_string(),
            http_port: 81,
            rtsp_port: 554,
            data_port: 6036,
            analog_max: 0,
            ip_max: 0,
            total_max: 0,
            bandwidth_mb: 0,
            used_bandwidth_kb: 0,
            support_talk: false,
            audio_in_num: 0,
            user_id: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelType {
    Analog,
    Ip,
    Other(String),
}

impl ChannelType {
    pub fn label_vi(&self) -> &str {
        match self {
            ChannelType::Analog => "Analog",
            ChannelType::Ip => "IP",
            ChannelType::Other(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordingStatus {
    Recording,
    NotRecording,
    Off,
    Abnormal,
    Unknown(String),
}

impl RecordingStatus {
    pub fn from_xml(s: &str) -> Self {
        match s.trim() {
            "recording" => Self::Recording,
            "noRecording" => Self::NotRecording,
            "off" => Self::Off,
            "recordingAbnormal" => Self::Abnormal,
            "" => Self::Off,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn label_vi(&self) -> &str {
        match self {
            Self::Recording => "Đang ghi",
            Self::NotRecording => "Chưa ghi",
            Self::Off => "Tắt",
            Self::Abnormal => "Lỗi ghi hình",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MotionStatus {
    Alarming,
    Normal,
    Off,
    NoSupport,
    Unknown(String),
}

impl MotionStatus {
    pub fn from_xml(s: &str) -> Self {
        match s.trim() {
            "alarming" => Self::Alarming,
            "noAlarming" => Self::Normal,
            "off" => Self::Off,
            "noSupport" => Self::NoSupport,
            "" => Self::Off,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn label_vi(&self) -> &str {
        match self {
            Self::Alarming => "Có chuyển động!",
            Self::Normal => "Bình thường",
            Self::Off => "Tắt",
            Self::NoSupport => "Không hỗ trợ",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraChannel {
    pub guid: String,
    pub channel_num: u32,
    pub name: String,
    pub chl_type: ChannelType,
    pub ip: String,
    pub port: u16,
    pub manufacturer: String,
    pub online: bool,
    pub recording_status: RecordingStatus,
    pub motion_status: MotionStatus,
    pub sub_codec: String,
    pub sub_res: String,
    pub sub_fps: String,
    pub rtsp_main_url: String,
    pub rtsp_sub_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub id: String,
    pub slot: String,
    pub model: String,
    pub serial: String,
    pub size_mb: u64,
    pub status: String,
}

impl DiskInfo {
    pub fn size_human(&self) -> String {
        let gb = self.size_mb as f64 / 1024.0;
        if gb >= 1000.0 {
            format!("{:.2} TB ({:.0} GB)", gb / 1024.0, gb)
        } else {
            format!("{gb:.1} GB")
        }
    }

    pub fn status_vi(&self) -> String {
        match self.status.trim() {
            "read/write" => "Đọc/Ghi (Tốt)".to_string(),
            "read" => "Chỉ đọc".to_string(),
            "bad" => "Lỗi ổ cứng!".to_string(),
            "" => "Không rõ".to_string(),
            other => other.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelOsdConfig {
    pub guid: String,
    pub name: String,
    pub display_name: bool,
    pub name_x: String,
    pub name_y: String,
    pub display_time: bool,
    pub time_x: String,
    pub time_y: String,
    pub date_format: String,
    pub time_format: String,
}

impl Default for ChannelOsdConfig {
    fn default() -> Self {
        Self {
            guid: String::new(),
            name: String::new(),
            display_name: true,
            name_x: "0".to_string(),
            name_y: "0".to_string(),
            display_time: true,
            time_x: "0".to_string(),
            time_y: "0".to_string(),
            date_format: "day-month-year".to_string(),
            time_format: "24".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NvrFullState {
    pub info: DeviceSystemInfo,
    pub channels: Vec<CameraChannel>,
    pub disks: Vec<DiskInfo>,
}

#[derive(Debug, Clone)]
pub struct AddIpCameraRequest {
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub manufacturer: String, // "ONVIF" or "TVT"
}

pub struct NvmsClient {
    pub host: String,
    pub http_port: u16,
    pub username: String,
    pub password: String,
    auth_header: String,
}

impl NvmsClient {
    pub fn new(host: &str, http_port: u16, username: &str, password: &str) -> Result<Self, String> {
        let raw = format!("{username}:{password}");
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
        Ok(Self {
            host: host.trim().to_string(),
            http_port,
            username: username.to_string(),
            password: password.to_string(),
            auth_header: format!("Basic {encoded}"),
        })
    }

    /// Sends an HTTP/1.1 POST using exact Title-Case headers.
    /// Older TVT NVMS-9000 firmware (2016) does case-sensitive header matching
    /// and closes the TCP connection if headers like `Content-Length` or `Authorization`
    /// are lowercased (which hyper/reqwest do unconditionally on the wire).
    pub fn post_xml(&self, action: &str, body: &str) -> Result<String, String> {
        let addr_str = format!("{}:{}", self.host, self.http_port);
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Không phân giải được địa chỉ {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("Không tìm thấy IP cho {addr_str}"))?;

        let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(4))
            .map_err(|e| format!("Lỗi kết nối tới http://{addr_str}/{action}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let body_bytes = body.as_bytes();
        let req = format!(
            "POST /{action} HTTP/1.1\r\n\
             Host: {addr_str}\r\n\
             Authorization: {}\r\n\
             Content-Type: text/xml; charset=utf-8\r\n\
             Content-Length: {}\r\n\
             User-Agent: RustCamVMS/1.0\r\n\
             Connection: close\r\n\r\n",
            self.auth_header,
            body_bytes.len()
        );
        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.write_all(body_bytes))
            .and_then(|_| stream.flush())
            .map_err(|e| format!("Lỗi gửi yêu cầu /{action}: {e}"))?;

        let mut raw_resp = Vec::with_capacity(4096);
        stream
            .read_to_end(&mut raw_resp)
            .map_err(|e| format!("Lỗi đọc phản hồi từ /{action}: {e}"))?;

        let header_end = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| format!("Phản hồi HTTP không hợp lệ từ /{action} ({} bytes)", raw_resp.len()))?;

        let header_str = String::from_utf8_lossy(&raw_resp[..header_end]);
        let status_line = header_str.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        if !(200..300).contains(&status_code) {
            return Err(format!("API /{action} trả về HTTP {status_code} ({status_line})"));
        }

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

        Ok(String::from_utf8_lossy(&decoded_body).into_owned())
    }

    pub fn login(&self) -> Result<String, String> {
        let xml = self.post_xml("doLogin", EMPTY_REQUEST_XML)?;
        let doc = parse_xml(&xml, "doLogin")?;
        check_nvms_status(&doc, "doLogin")?;
        let user_id = find_descendant_text(&doc, "userId").unwrap_or_default();
        Ok(user_id)
    }

    pub fn fetch_full_state(&self, rtsp_port_override: Option<u16>) -> Result<NvrFullState, String> {
        let user_id = self.login()?;
        let mut info = DeviceSystemInfo {
            http_port: self.http_port,
            user_id,
            ..Default::default()
        };

        // Basic config
        if let Ok(xml) = self.post_xml("queryBasicCfg", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryBasicCfg") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    info.product_model = child_text(content, "productModel").unwrap_or_else(|| "DVR".into());
                    info.serial_number = child_text(content, "sn").unwrap_or_default();
                    info.firmware_version = child_text(content, "softwareVersion").unwrap_or_default();
                    info.hardware_version = child_text(content, "hardwareVersion").unwrap_or_default();
                    info.kernel_version = child_text(content, "kenerlVersion").unwrap_or_default();
                    info.video_type = child_text(content, "videoType").unwrap_or_else(|| "PAL".into());
                }
            }
        }

        // System capabilities
        if let Ok(xml) = self.post_xml("querySystemCaps", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "querySystemCaps") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    info.total_max = child_u32(content, "chlMaxCount").unwrap_or(0);
                    info.analog_max = child_u32(content, "analogChlCount").unwrap_or(0);
                    info.ip_max = child_u32(content, "ipChlMaxCount").unwrap_or(0);
                    info.bandwidth_mb = child_u32(content, "totalBandwidth").unwrap_or(0);
                    info.used_bandwidth_kb = child_u32(content, "usedTotalBandwidth").unwrap_or(0);
                    info.support_talk = child_text(content, "supportTalk")
                        .map(|v| v.eq_ignore_ascii_case("true"))
                        .unwrap_or(false);
                    info.audio_in_num = child_u32(content, "audioInNum").unwrap_or(0);
                }
            }
        }

        // Network port config
        if let Ok(xml) = self.post_xml("queryNetPortCfg", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryNetPortCfg") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    info.http_port = child_u16(content, "httpPort").unwrap_or(self.http_port);
                    info.data_port = child_u16(content, "netPort").unwrap_or(6036);
                    info.rtsp_port = child_u16(content, "rtspPort").unwrap_or(554);
                }
            }
        }
        let rtsp_port = rtsp_port_override.unwrap_or(info.rtsp_port);

        // Channel list
        let dev_xml = self.post_xml("queryDevList", EMPTY_REQUEST_XML)?;
        let dev_doc = parse_xml(&dev_xml, "queryDevList")?;
        check_nvms_status(&dev_doc, "queryDevList")?;

        let mut channels = Vec::new();
        if let Some(content) = find_child_tag(dev_doc.root_element(), "content") {
            for (idx, item) in content.children().filter(|n| n.has_tag_name("item")).enumerate() {
                let guid = item.attribute("id").unwrap_or("").trim().to_string();
                let channel_num = parse_channel_num_from_guid(&guid).unwrap_or((idx + 1) as u32);
                let name = child_text(item, "name")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("Camera{channel_num}"));
                let ip = child_text(item, "ip").unwrap_or_default();
                let port = child_u16(item, "port").unwrap_or(0);
                let manufacturer = child_text(item, "manufacturer").unwrap_or_default();
                let chl_type_raw = child_text(item, "chlType").unwrap_or_default();
                let chl_type = match chl_type_raw.to_lowercase().as_str() {
                    "analog" => ChannelType::Analog,
                    "ip" | "ipcamera" => ChannelType::Ip,
                    "" => {
                        if !ip.is_empty() {
                            ChannelType::Ip
                        } else {
                            ChannelType::Analog
                        }
                    }
                    other => ChannelType::Other(other.to_string()),
                };

                let rtsp_main_url = format!(
                    "rtsp://{}:{}/?chID={channel_num}&streamType=main",
                    self.host, rtsp_port
                );
                let rtsp_sub_url = format!(
                    "rtsp://{}:{}/?chID={channel_num}&streamType=sub",
                    self.host, rtsp_port
                );

                channels.push(CameraChannel {
                    guid,
                    channel_num,
                    name,
                    chl_type,
                    ip,
                    port,
                    manufacturer,
                    online: true,
                    recording_status: RecordingStatus::Off,
                    motion_status: MotionStatus::Off,
                    sub_codec: String::new(),
                    sub_res: String::new(),
                    sub_fps: String::new(),
                    rtsp_main_url,
                    rtsp_sub_url,
                });
            }
        }

        // Merge online status & recording/motion status
        self.merge_channel_statuses(&mut channels);

        // Merge encode info
        let enc_req = format!("{REQUEST_HEADER}<requireField><name/><sub/></requireField></request>");
        if let Ok(xml) = self.post_xml("queryNodeEncodeInfo", &enc_req) {
            if let Ok(doc) = parse_xml(&xml, "queryNodeEncodeInfo") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    for item in content.children().filter(|n| n.has_tag_name("item")) {
                        let id = item.attribute("id").unwrap_or("").trim();
                        if let Some(sub) = find_child_tag(item, "sub") {
                            if let Some(ch) = channels.iter_mut().find(|c| c.guid.eq_ignore_ascii_case(id)) {
                                ch.sub_codec = sub.attribute("enct").unwrap_or("").to_uppercase();
                                ch.sub_res = sub.attribute("res").unwrap_or("").to_string();
                                ch.sub_fps = sub.attribute("fps").unwrap_or("").to_string();
                            }
                        }
                    }
                }
            }
        }

        // Disk info
        let mut disks = Vec::new();
        let mut disk_statuses: HashMap<String, String> = HashMap::new();
        if let Ok(xml) = self.post_xml("queryDiskStatus", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryDiskStatus") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    for item in content.children().filter(|n| n.has_tag_name("item")) {
                        let id = item.attribute("id").unwrap_or("").trim().to_uppercase();
                        let st = item.text().unwrap_or("").trim().to_string();
                        if !id.is_empty() {
                            disk_statuses.insert(id, st);
                        }
                    }
                }
            }
        }

        if let Ok(xml) = self.post_xml("queryStorageDevInfo", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryStorageDevInfo") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    if let Some(disk_list) = find_child_tag(content, "diskList") {
                        for item in disk_list.children().filter(|n| n.has_tag_name("item")) {
                            let id = item.attribute("id").unwrap_or("").trim().to_string();
                            let status = disk_statuses
                                .get(&id.to_uppercase())
                                .cloned()
                                .unwrap_or_else(|| "unknown".to_string());
                            let slot = child_text(item, "slotIndex").unwrap_or_else(|| "-".into());
                            let model = child_text(item, "model").unwrap_or_else(|| "HDD".into());
                            let serial = child_text(item, "serialNum").unwrap_or_default();
                            let size_mb = child_text(item, "size")
                                .and_then(|s| s.parse::<u64>().ok())
                                .unwrap_or(0);
                            disks.push(DiskInfo {
                                id,
                                slot,
                                model,
                                serial,
                                size_mb,
                                status,
                            });
                        }
                    }
                }
            }
        }

        channels.sort_by_key(|c| c.channel_num);

        Ok(NvrFullState {
            info,
            channels,
            disks,
        })
    }

    pub fn merge_channel_statuses(&self, channels: &mut [CameraChannel]) {
        if let Ok(xml) = self.post_xml("queryOnlineChlList", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryOnlineChlList") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    let online_ids: HashSet<String> = content
                        .children()
                        .filter(|n| n.has_tag_name("item"))
                        .filter_map(|n| n.attribute("id"))
                        .map(|s| s.trim().to_uppercase())
                        .collect();
                    for ch in channels.iter_mut() {
                        ch.online = online_ids.contains(&ch.guid.to_uppercase());
                    }
                }
            }
        }

        if let Ok(xml) = self.post_xml("queryChlStatus", EMPTY_REQUEST_XML) {
            if let Ok(doc) = parse_xml(&xml, "queryChlStatus") {
                if let Some(content) = find_child_tag(doc.root_element(), "content") {
                    for item in content.children().filter(|n| n.has_tag_name("item")) {
                        let chl_id = find_child_tag(item, "chl")
                            .and_then(|c| c.attribute("id"))
                            .unwrap_or("")
                            .trim();
                        if let Some(ch) = channels.iter_mut().find(|c| c.guid.eq_ignore_ascii_case(chl_id)) {
                            let motion = child_text(item, "motionStatus").unwrap_or_default();
                            let rec = child_text(item, "recStatus").unwrap_or_default();
                            ch.motion_status = MotionStatus::from_xml(&motion);
                            ch.recording_status = RecordingStatus::from_xml(&rec);
                        }
                    }
                }
            }
        }
    }

    pub fn fetch_status_snapshot(
        &self,
    ) -> Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String> {
        let mut online_ids = HashSet::new();
        if let Ok(xml) = self.post_xml("queryOnlineChlList", EMPTY_REQUEST_XML) {
            let doc = parse_xml(&xml, "queryOnlineChlList")?;
            if let Some(content) = find_child_tag(doc.root_element(), "content") {
                for item in content.children().filter(|n| n.has_tag_name("item")) {
                    if let Some(id) = item.attribute("id") {
                        online_ids.insert(id.trim().to_uppercase());
                    }
                }
            }
        }

        let mut statuses = HashMap::new();
        let xml = self.post_xml("queryChlStatus", EMPTY_REQUEST_XML)?;
        let doc = parse_xml(&xml, "queryChlStatus")?;
        check_nvms_status(&doc, "queryChlStatus")?;
        if let Some(content) = find_child_tag(doc.root_element(), "content") {
            for item in content.children().filter(|n| n.has_tag_name("item")) {
                if let Some(id) = find_child_tag(item, "chl").and_then(|c| c.attribute("id")) {
                    let motion = MotionStatus::from_xml(&child_text(item, "motionStatus").unwrap_or_default());
                    let rec = RecordingStatus::from_xml(&child_text(item, "recStatus").unwrap_or_default());
                    statuses.insert(id.trim().to_uppercase(), (motion, rec));
                }
            }
        }
        Ok((online_ids, statuses))
    }

    pub fn get_channel_osd(&self, guid: &str) -> Result<ChannelOsdConfig, String> {
        let req = format!(
            "{REQUEST_HEADER}<condition><chlId>{}</chlId></condition></request>",
            xml_escape(guid)
        );
        let xml = self.post_xml("queryIPChlORChlOSD", &req)?;
        let doc = parse_xml(&xml, "queryIPChlORChlOSD")?;
        check_nvms_status(&doc, "queryIPChlORChlOSD")?;

        let mut cfg = ChannelOsdConfig {
            guid: guid.to_string(),
            ..Default::default()
        };

        if let Some(chl) = find_child_tag(doc.root_element(), "content")
            .and_then(|c| find_child_tag(c, "chl"))
        {
            if let Some(t) = find_child_tag(chl, "time") {
                cfg.display_time = child_text(t, "switch")
                    .map(|v| v.eq_ignore_ascii_case("true"))
                    .unwrap_or(true);
                cfg.time_x = child_text(t, "X").unwrap_or_else(|| "0".into());
                cfg.time_y = child_text(t, "Y").unwrap_or_else(|| "0".into());
                cfg.date_format = child_text(t, "dateFormat").unwrap_or_else(|| "day-month-year".into());
                cfg.time_format = child_text(t, "timeFormat").unwrap_or_else(|| "24".into());
            }
            if let Some(n) = find_child_tag(chl, "chlName") {
                cfg.display_name = child_text(n, "switch")
                    .map(|v| v.eq_ignore_ascii_case("true"))
                    .unwrap_or(true);
                cfg.name_x = child_text(n, "X").unwrap_or_else(|| "0".into());
                cfg.name_y = child_text(n, "Y").unwrap_or_else(|| "0".into());
                cfg.name = child_text(n, "name").unwrap_or_default();
            }
        }
        Ok(cfg)
    }

    pub fn set_channel_osd(&self, osd: &ChannelOsdConfig) -> Result<(), String> {
        let req = format!(
            "{REQUEST_HEADER}\
            <types>\
              <dateFormat><enum>year-month-day</enum><enum>month-day-year</enum><enum>day-month-year</enum></dateFormat>\
              <timeFormat><enum>24</enum><enum>12</enum></timeFormat>\
            </types>\
            <content>\
              <chl id=\"{}\">\
                <time>\
                  <switch>{}</switch>\
                  <X>{}</X>\
                  <Y>{}</Y>\
                  <dateFormat type=\"dateFormat\">{}</dateFormat>\
                  <timeFormat type=\"timeFormat\">{}</timeFormat>\
                </time>\
                <chlName>\
                  <switch>{}</switch>\
                  <X>{}</X>\
                  <Y>{}</Y>\
                  <name><![CDATA[{}]]></name>\
                </chlName>\
              </chl>\
            </content></request>",
            xml_escape(&osd.guid),
            if osd.display_time { "true" } else { "false" },
            xml_escape(&osd.time_x),
            xml_escape(&osd.time_y),
            xml_escape(&osd.date_format),
            xml_escape(&osd.time_format),
            if osd.display_name { "true" } else { "false" },
            xml_escape(&osd.name_x),
            xml_escape(&osd.name_y),
            cdata_safe(&osd.name),
        );
        let xml = self.post_xml("editIPChlORChlOSD", &req)?;
        let doc = parse_xml(&xml, "editIPChlORChlOSD")?;
        check_nvms_status(&doc, "editIPChlORChlOSD")
    }

    pub fn rename_channel(&self, guid: &str, new_name: &str) -> Result<(), String> {
        let req = format!(
            "{REQUEST_HEADER}<content><id>{}</id><name><![CDATA[{}]]></name></content></request>",
            xml_escape(guid),
            cdata_safe(new_name.trim())
        );
        let xml = self.post_xml("editDev", &req)?;
        let doc = parse_xml(&xml, "editDev")?;
        check_nvms_status(&doc, "editDev")
    }

    pub fn add_ip_camera(&self, req: &AddIpCameraRequest) -> Result<(), String> {
        let protocol = if req.manufacturer.eq_ignore_ascii_case("TVT") {
            "TVT_IPCAMERA"
        } else {
            "ONVIF"
        };
        let xml_body = format!(
            "{REQUEST_HEADER}<content type=\"list\"><item>\
              <name><![CDATA[{}]]></name>\
              <ip>{}</ip>\
              <port>{}</port>\
              <userName><![CDATA[{}]]></userName>\
              <password><![CDATA[{}]]></password>\
              <index>0</index>\
              <manufacturer>{}</manufacturer>\
              <protocolType>{protocol}</protocolType>\
              <productModel></productModel>\
            </item></content></request>",
            cdata_safe(req.name.trim()),
            xml_escape(req.ip.trim()),
            req.port,
            cdata_safe(req.username.trim()),
            cdata_safe(&req.password),
            xml_escape(req.manufacturer.trim()),
        );
        let xml = self.post_xml("createDevList", &xml_body)?;
        let doc = parse_xml(&xml, "createDevList")?;
        check_nvms_status(&doc, "createDevList")
    }

    pub fn delete_ip_camera(&self, guid: &str, name: &str) -> Result<(), String> {
        let req = format!(
            "{REQUEST_HEADER}<condition><devIds type=\"list\"><item id=\"{}\"><![CDATA[{}]]></item></devIds></condition></request>",
            xml_escape(guid),
            cdata_safe(name)
        );
        let xml = self.post_xml("delDevList", &req)?;
        let doc = parse_xml(&xml, "delDevList")?;
        check_nvms_status(&doc, "delDevList")
    }

    /// Queries the list of dates (`YYYY-MM-DD`) that have recorded video on the specified channel.
    pub fn query_recording_dates(&self, chl_guid: &str) -> Result<Vec<String>, String> {
        let req = format!(
            "{REQUEST_HEADER}<condition><chlId>{}</chlId></condition></request>",
            xml_escape(chl_guid)
        );
        let xml = self.post_xml("queryDatesExistRec", &req)?;
        let doc = parse_xml(&xml, "queryDatesExistRec")?;
        check_nvms_status(&doc, "queryDatesExistRec")?;
        let mut dates = Vec::new();
        for node in doc.descendants().filter(|n| n.is_element() && n.has_tag_name("item")) {
            if let Some(txt) = node.text() {
                let d = txt.trim();
                if d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-' {
                    dates.push(d.to_string());
                }
            }
        }
        dates.sort();
        Ok(dates)
    }
}

/// Parses 1-based channel number from NVMS GUID like `{0000000F-0000-0000-0000-000000000000}` -> `15`.
pub fn parse_channel_num_from_guid(guid: &str) -> Option<u32> {
    let trimmed = guid.trim().trim_matches(|c| c == '{' || c == '}');
    let first = trimmed.split('-').next()?;
    if first.len() == 8 {
        let val = u32::from_str_radix(first, 16).ok()?;
        if val > 0 && val <= 256 {
            return Some(val);
        }
    }
    None
}

fn parse_xml<'a>(xml: &'a str, action: &str) -> Result<Document<'a>, String> {
    let stripped = xml.trim_start_matches('\u{feff}');
    Document::parse(stripped).map_err(|e| format!("Lỗi đọc XML từ /{action}: {e}"))
}

fn check_nvms_status(doc: &Document<'_>, action: &str) -> Result<(), String> {
    let status = find_child_tag(doc.root_element(), "status")
        .and_then(|n| n.text())
        .unwrap_or("")
        .trim();
    if status.eq_ignore_ascii_case("success") {
        return Ok(());
    }
    let err_code = find_child_tag(doc.root_element(), "errorCode")
        .and_then(|n| n.text())
        .unwrap_or("")
        .trim();
    let msg = match err_code {
        "536870947" | "536870948" => "Sai tài khoản hoặc mật khẩu",
        "536870951" => "Tài khoản đang bị khóa",
        "536870953" => "Tài khoản bị giới hạn quyền đăng nhập",
        "536870970" => "Tên kênh đã tồn tại",
        "536870913" => "IP/Port thiết bị đã tồn tại",
        "536870923" => "Tài nguyên không tồn tại",
        _ if !err_code.is_empty() => return Err(format!("/{action} thất bại (mã lỗi: {err_code})")),
        _ => "Không rõ lỗi từ đầu ghi",
    };
    Err(format!("/{action} thất bại: {msg}"))
}

fn find_child_tag<'a, 'input>(node: Node<'a, 'input>, tag: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|n| n.is_element() && n.has_tag_name(tag))
}

fn find_descendant_text(doc: &Document<'_>, tag: &str) -> Option<String> {
    doc.descendants()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn child_text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    find_child_tag(node, tag)
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
}

fn child_u32(node: Node<'_, '_>, tag: &str) -> Option<u32> {
    child_text(node, tag)?.parse::<u32>().ok()
}

fn child_u16(node: Node<'_, '_>, tag: &str) -> Option<u16> {
    child_text(node, tag)?.parse::<u16>().ok()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut pos = 0;
    while pos < data.len() {
        let Some(crlf) = data[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = String::from_utf8_lossy(&data[pos..pos + crlf]);
        let size_hex = size_str.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        if chunk_len == 0 {
            break;
        }
        pos += crlf + 2;
        if pos + chunk_len > data.len() {
            break;
        }
        out.extend_from_slice(&data[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
    out
}

fn cdata_safe(s: &str) -> String {
    s.replace("]]>", "]]]]><![CDATA[>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_channel_num_from_guid() {
        assert_eq!(parse_channel_num_from_guid("{00000001-0000-0000-0000-000000000000}"), Some(1));
        assert_eq!(parse_channel_num_from_guid("{0000000F-0000-0000-0000-000000000000}"), Some(15));
        assert_eq!(parse_channel_num_from_guid("{00000010-0000-0000-0000-000000000000}"), Some(16));
    }
}
