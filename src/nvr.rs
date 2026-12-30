use crate::config::{detect_protocol_hint, DeviceProtocol, NvrDeviceConfig};
use crate::dahua::DahuaClient;
use crate::isapi::IsapiClient;
use crate::nvms::{
    AddIpCameraRequest, CameraChannel, ChannelOsdConfig, MotionStatus, NvmsClient, NvrFullState,
    RecordingStatus,
};
use crate::onvif::OnvifClient;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct RecordingSegment {
    pub start_time_str: String,
    pub end_time_str: String,
    pub start_sec: u32,
    pub end_sec: u32,
    pub record_type: String,
    pub track_id: u32,
    pub size_bytes: u64,
    pub playback_uri: String,
}

#[derive(Debug, Clone)]
pub struct PlaybackSearchResult {
    pub date: String,
    pub segments: Vec<RecordingSegment>,
    pub available_dates: Vec<String>,
    pub note: Option<String>,
}

fn resolve_protocol(dev: &NvrDeviceConfig, resolved: Option<DeviceProtocol>) -> DeviceProtocol {
    if let Some(p) = resolved {
        if p != DeviceProtocol::Auto {
            return p;
        }
    }
    if dev.protocol != DeviceProtocol::Auto {
        return dev.protocol;
    }
    detect_protocol_hint(&dev.web_url)
}

fn try_fetch_protocol(
    dev: &NvrDeviceConfig,
    proto: DeviceProtocol,
) -> Result<NvrFullState, String> {
    match proto {
        DeviceProtocol::TvtNvms9000 => {
            NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .fetch_full_state(dev.rtsp_port_override)
        }
        DeviceProtocol::HikvisionIsapi => {
            IsapiClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .fetch_full_state(dev.rtsp_port_override)
        }
        DeviceProtocol::DahuaCgi => {
            DahuaClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .fetch_full_state(dev.rtsp_port_override)
        }
        DeviceProtocol::Onvif => OnvifClient::new(
            &dev.host,
            dev.http_port,
            &dev.web_url,
            &dev.username,
            &dev.password,
        )?
        .fetch_full_state(dev.rtsp_port_override),
        DeviceProtocol::Auto => Err("Chưa xác định giao thức".to_string()),
    }
}

pub fn fetch_full_state(dev: &NvrDeviceConfig) -> Result<(DeviceProtocol, NvrFullState), String> {
    if dev.protocol != DeviceProtocol::Auto {
        let state = try_fetch_protocol(dev, dev.protocol)?;
        return Ok((dev.protocol, state));
    }

    let hint = detect_protocol_hint(&dev.web_url);
    let base_order: [DeviceProtocol; 4] = if dev.http_port == 81 {
        [
            DeviceProtocol::TvtNvms9000,
            DeviceProtocol::HikvisionIsapi,
            DeviceProtocol::DahuaCgi,
            DeviceProtocol::Onvif,
        ]
    } else {
        [
            DeviceProtocol::HikvisionIsapi,
            DeviceProtocol::DahuaCgi,
            DeviceProtocol::Onvif,
            DeviceProtocol::TvtNvms9000,
        ]
    };

    let mut candidates = Vec::with_capacity(4);
    if hint != DeviceProtocol::Auto {
        candidates.push(hint);
    }
    for p in base_order {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    }

    let mut errors = Vec::new();
    for proto in candidates {
        match try_fetch_protocol(dev, proto) {
            Ok(state) => return Ok((proto, state)),
            Err(e) => errors.push(format!("{}: {e}", proto.label_vi())),
        }
    }
    Err(format!(
        "Không tự nhận diện được giao thức ({})",
        errors.join(" | ")
    ))
}

pub fn fetch_status_snapshot(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
) -> Result<(HashSet<String>, HashMap<String, (MotionStatus, RecordingStatus)>), String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi => {
            IsapiClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .fetch_status_snapshot()
        }
        DeviceProtocol::DahuaCgi => {
            DahuaClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .fetch_status_snapshot()
        }
        DeviceProtocol::Onvif => OnvifClient::new(
            &dev.host,
            dev.http_port,
            &dev.web_url,
            &dev.username,
            &dev.password,
        )?
        .fetch_status_snapshot(),
        _ => NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
            .fetch_status_snapshot(),
    }
}

pub fn get_channel_osd(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    guid: &str,
) -> Result<ChannelOsdConfig, String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi => {
            IsapiClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .get_channel_osd(guid)
        }
        DeviceProtocol::DahuaCgi => {
            DahuaClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .get_channel_osd(guid)
        }
        DeviceProtocol::Onvif => Err(
            "Thiết bị ONVIF chưa hỗ trợ đồng bộ OSD trực tiếp — vui lòng chỉnh tên/OSD trên giao diện Web của camera hoặc đầu ghi."
                .to_string(),
        ),
        _ => NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
            .get_channel_osd(guid),
    }
}

pub fn save_channel_name_and_osd(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    guid: &str,
    osd: &ChannelOsdConfig,
    new_name: &str,
) -> Result<(), String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi => {
            IsapiClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .set_channel_osd_and_rename(guid, osd, new_name)
        }
        DeviceProtocol::DahuaCgi => {
            DahuaClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .set_channel_osd_and_rename(guid, osd, new_name)
        }
        DeviceProtocol::Onvif => Err(
            "Thiết bị ONVIF chưa hỗ trợ ghi tên/OSD trực tiếp — vui lòng thao tác trên giao diện Web của thiết bị."
                .to_string(),
        ),
        _ => {
            let c = NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?;
            let _ = c.set_channel_osd(osd);
            c.rename_channel(guid, new_name)
        }
    }
}

pub fn add_ip_camera(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    req: &AddIpCameraRequest,
) -> Result<(), String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi | DeviceProtocol::DahuaCgi | DeviceProtocol::Onvif => Err(
            "Giao thức này chưa hỗ trợ gán IP trực tiếp từ app. Vui lòng dùng nút '+ Camera RTSP' hoặc giao diện web của đầu ghi.".to_string(),
        ),
        _ => NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
            .add_ip_camera(req),
    }
}

pub fn delete_ip_camera(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    guid: &str,
    name: &str,
) -> Result<(), String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi | DeviceProtocol::DahuaCgi | DeviceProtocol::Onvif => Err(
            "Giao thức này chưa hỗ trợ xóa kênh IP trực tiếp từ app. Vui lòng thao tác trên giao diện web của đầu ghi.".to_string(),
        ),
        _ => NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
            .delete_ip_camera(guid, name),
    }
}

pub fn search_recordings(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    ch: &CameraChannel,
    date_ymd: &str,
    rtsp_port: u16,
) -> Result<PlaybackSearchResult, String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi => {
            IsapiClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .search_recordings(ch.channel_num, date_ymd, rtsp_port)
        }
        DeviceProtocol::DahuaCgi => {
            DahuaClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?
                .search_recordings(ch.channel_num, date_ymd, rtsp_port)
        }
        DeviceProtocol::Onvif => OnvifClient::new(
            &dev.host,
            dev.http_port,
            &dev.web_url,
            &dev.username,
            &dev.password,
        )?
        .search_recordings(ch.channel_num, date_ymd, dev.rtsp_port_override),
        _ => {
            let client =
                NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)?;
            let dates = client.query_recording_dates(&ch.guid).unwrap_or_default();
            let note = if dates.is_empty() {
                "Đầu ghi TVT đời cũ chỉ hỗ trợ xem lại qua cổng riêng 6036 / plugin IE ActiveX (không mở RTSP xem lại). Không tìm thấy ngày có bản ghi hoặc vui lòng nhấn 'Mở Web Đầu ghi'.".to_string()
            } else {
                let first = &dates[0];
                let last = &dates[dates.len() - 1];
                format!(
                    "Đầu ghi TVT tìm thấy {} ngày có bản ghi ({} → {}).\nLưu ý: Firmware TVT truyền phát xem lại qua cổng riêng 6036 / plugin ActiveX (chưa hỗ trợ phát trực tiếp qua RTSP).\nVui lòng nhấn 'Mở Web Đầu ghi' hoặc xem file MP4 đã ghi ở tab 'Ảnh & Video'.",
                    dates.len(),
                    first,
                    last
                )
            };
            Ok(PlaybackSearchResult {
                date: date_ymd.to_string(),
                segments: Vec::new(),
                available_dates: dates,
                note: Some(note),
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_playback_rtsp_url(
    dev: &NvrDeviceConfig,
    resolved: Option<DeviceProtocol>,
    ch: &CameraChannel,
    rtsp_port: u16,
    date_ymd: &str,
    start_sec: u32,
    end_sec: u32,
    segments: &[RecordingSegment],
) -> Result<String, String> {
    match resolve_protocol(dev, resolved) {
        DeviceProtocol::HikvisionIsapi => Ok(IsapiClient::build_playback_rtsp_url(
            &dev.host,
            rtsp_port,
            ch.channel_num * 100 + 1,
            date_ymd,
            start_sec,
            end_sec,
        )),
        DeviceProtocol::DahuaCgi => Ok(DahuaClient::build_playback_rtsp_url(
            &dev.host,
            rtsp_port,
            ch.channel_num,
            date_ymd,
            start_sec,
            end_sec,
        )),
        DeviceProtocol::Onvif => segments
            .iter()
            .find(|s| start_sec >= s.start_sec && start_sec <= s.end_sec && !s.playback_uri.is_empty())
            .or_else(|| segments.iter().find(|s| !s.playback_uri.is_empty()))
            .map(|s| s.playback_uri.clone())
            .ok_or_else(|| {
                "Thiết bị ONVIF này không cung cấp luồng RTSP xem lại (Profile G).".to_string()
            }),
        _ => Err(
            "Đầu ghi TVT đời cũ không hỗ trợ xem lại qua RTSP — vui lòng nhấn 'Mở Web Đầu ghi'."
                .to_string(),
        ),
    }
}

pub fn logout_device(dev: &NvrDeviceConfig, protocol: Option<DeviceProtocol>) {
    if resolve_protocol(dev, protocol) == DeviceProtocol::TvtNvms9000 {
        if let Ok(client) = NvmsClient::new(&dev.host, dev.http_port, &dev.username, &dev.password)
        {
            client.logout();
        }
    }
}
