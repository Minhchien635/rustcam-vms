use camera_app::config::{detect_protocol_hint, parse_web_url, AppConfig, DeviceProtocol};
use camera_app::rtsp::sanitize_h264_access_unit;

#[test]
fn offline_config_roundtrip_and_protocol_detection() {
    let cfg = AppConfig::default();
    assert_eq!(cfg.schema_version, 5);
    assert!(cfg.devices.is_empty());
    assert!(cfg.custom_cameras.is_empty());

    let json = serde_json::to_string_pretty(&cfg).expect("serialize default config");
    let reloaded: AppConfig = serde_json::from_str(&json).expect("deserialize default config");
    assert_eq!(reloaded.schema_version, 5);
    assert!(reloaded.devices.is_empty());

    let (host, port) = parse_web_url("http://192.168.1.100/doc/page/login.asp");
    assert_eq!(host, "192.168.1.100");
    assert_eq!(port, 80);
    assert_eq!(
        detect_protocol_hint("http://192.168.1.100/doc/page/login.asp"),
        DeviceProtocol::HikvisionIsapi
    );

    assert_eq!(
        detect_protocol_hint("http://192.168.1.101:81/Pages/login.htm"),
        DeviceProtocol::TvtNvms9000
    );
    assert_eq!(
        detect_protocol_hint("http://192.168.1.102"),
        DeviceProtocol::Auto
    );
    assert_eq!(
        detect_protocol_hint("http://192.168.1.103:8080/onvif/device_service"),
        DeviceProtocol::Onvif
    );
}

#[test]
fn offline_h264_sanitizer_smoke_test() {
    let mut clean_au = vec![0u8, 0, 0, 1, 0x61, 0x80];
    clean_au.resize(4 + 512, 0x55);
    let (san, had_garbage, first_vcl) = sanitize_h264_access_unit(&clean_au);
    assert!(!had_garbage);
    assert_eq!(first_vcl, Some(0x61));
    assert_eq!(san.len(), clean_au.len());

    let mut spill_au = Vec::new();
    spill_au.extend_from_slice(&[0u8, 0, 0, 1, 0x01, 0x80]);
    spill_au.resize(spill_au.len() + 256, 0x55);
    spill_au.extend_from_slice(&[0u8, 0, 0, 1, 0x01, 0x80]);
    spill_au.resize(spill_au.len() + 256, 0x55);
    let (_san2, had_garbage2, first_vcl2) = sanitize_h264_access_unit(&spill_au);
    assert!(had_garbage2);
    assert_eq!(first_vcl2, Some(0x01));
}
