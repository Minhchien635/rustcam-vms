use crate::rtsp::VideoCodec;
use std::ffi::c_void;
use std::slice;
use std::sync::OnceLock;
use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MFMediaType_Video,
    MFSTARTUP_LITE, MFVideoArea, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_HEVC_ES,
    MFVideoFormat_NV12, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_VERSION, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

// Microsoft native H.264 Decoder MFT (msmpeg2vdec.dll, built into Windows 7 SP1 32/64-bit+)
// Supports Baseline, Main, and High Profile (including 1080p) natively without FFmpeg.
const CLSID_MS_H264_DECODER_MFT: GUID = GUID::from_u128(0x62CE7E72_4C71_4D20_B15D_452831A87D9D);

type FnMFStartup = unsafe extern "system" fn(version: u32, dw_flags: u32) -> HRESULT;
type FnMFCreateMediaType = unsafe extern "system" fn(pp_type: *mut *mut c_void) -> HRESULT;
type FnMFCreateMemoryBuffer =
    unsafe extern "system" fn(cb_max_length: u32, pp_buffer: *mut *mut c_void) -> HRESULT;
type FnMFCreateSample = unsafe extern "system" fn(pp_sample: *mut *mut c_void) -> HRESULT;
type FnMFTEnumEx = unsafe extern "system" fn(
    guid_category: GUID,
    flags: u32,
    p_input_type: *const MFT_REGISTER_TYPE_INFO,
    p_output_type: *const MFT_REGISTER_TYPE_INFO,
    ppp_mft_activate: *mut *mut *mut c_void,
    pnum_mft_activate: *mut u32,
) -> HRESULT;

struct MfPlatApi {
    mf_startup: FnMFStartup,
    mf_create_media_type: FnMFCreateMediaType,
    mf_create_memory_buffer: FnMFCreateMemoryBuffer,
    mf_create_sample: FnMFCreateSample,
    mft_enum_ex: Option<FnMFTEnumEx>,
}

static MFPLAT_API: OnceLock<Result<MfPlatApi, String>> = OnceLock::new();

fn load_mfplat() -> Result<&'static MfPlatApi, String> {
    let res = MFPLAT_API.get_or_init(|| unsafe {
        let dll_name: Vec<u16> = "mfplat.dll\0".encode_utf16().collect();
        let hmod = LoadLibraryW(PCWSTR(dll_name.as_ptr())).map_err(|_| {
            "Máy thiếu thư viện giải mã video mfplat.dll (trên Windows 7 N/KN cần cài Media Feature Pack)."
                .to_string()
        })?;

        let get_fn = |name: &[u8]| -> Result<unsafe extern "system" fn() -> isize, String> {
            GetProcAddress(hmod, PCSTR(name.as_ptr())).ok_or_else(|| {
                format!(
                    "Không tìm thấy hàm {} trong mfplat.dll",
                    String::from_utf8_lossy(&name[..name.len().saturating_sub(1)])
                )
            })
        };

        let p_startup = get_fn(b"MFStartup\0")?;
        let p_media_type = get_fn(b"MFCreateMediaType\0")?;
        let p_mem_buf = get_fn(b"MFCreateMemoryBuffer\0")?;
        let p_sample = get_fn(b"MFCreateSample\0")?;
        let p_enum_ex = GetProcAddress(hmod, PCSTR(b"MFTEnumEx\0".as_ptr()));

        Ok(MfPlatApi {
            mf_startup: std::mem::transmute(p_startup),
            mf_create_media_type: std::mem::transmute(p_media_type),
            mf_create_memory_buffer: std::mem::transmute(p_mem_buf),
            mf_create_sample: std::mem::transmute(p_sample),
            mft_enum_ex: p_enum_ex.map(|p| std::mem::transmute(p)),
        })
    });
    res.as_ref().map_err(Clone::clone)
}

unsafe fn dyn_create_media_type(api: &MfPlatApi) -> Result<IMFMediaType, String> {
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = (api.mf_create_media_type)(&mut raw);
    if hr.is_err() || raw.is_null() {
        return Err(format!("MFCreateMediaType thất bại: {hr:?}"));
    }
    Ok(IMFMediaType::from_raw(raw))
}

unsafe fn dyn_create_memory_buffer(api: &MfPlatApi, max_len: u32) -> Result<IMFMediaBuffer, String> {
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = (api.mf_create_memory_buffer)(max_len, &mut raw);
    if hr.is_err() || raw.is_null() {
        return Err(format!("MFCreateMemoryBuffer thất bại: {hr:?}"));
    }
    Ok(IMFMediaBuffer::from_raw(raw))
}

unsafe fn dyn_create_sample(api: &MfPlatApi) -> Result<IMFSample, String> {
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = (api.mf_create_sample)(&mut raw);
    if hr.is_err() || raw.is_null() {
        return Err(format!("MFCreateSample thất bại: {hr:?}"));
    }
    Ok(IMFSample::from_raw(raw))
}

/// Top-down 32-bit BGRA frame (`[B, G, R, 255]`), matching Win32 GDI `BI_RGB` DIB byte order directly.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub struct H264MfDecoder {
    api: &'static MfPlatApi,
    codec: VideoCodec,
    activate: Option<IMFActivate>,
    mft: IMFTransform,
    coded_width: u32,
    coded_height: u32,
    display_width: u32,
    display_height: u32,
    stride: i32,
    crop_x: u32,
    crop_y: u32,
    min_output_buf_size: u32,
    caller_provides_samples: bool,
    output_configured: bool,
    sample_time_100ns: i64,
    reusable_out: Option<(IMFSample, IMFMediaBuffer, u32)>,
}

impl Drop for H264MfDecoder {
    fn drop(&mut self) {
        if let Some(ref act) = self.activate {
            unsafe {
                let _ = act.ShutdownObject();
            }
        }
    }
}

unsafe fn activate_hevc_mft(
    api: &MfPlatApi,
    low_latency: bool,
) -> Result<(IMFTransform, IMFActivate, GUID), String> {
    let enum_ex = api.mft_enum_ex.ok_or_else(|| {
        "Hệ điều hành không hỗ trợ tìm bộ giải mã H.265/HEVC (thiếu MFTEnumEx).".to_string()
    })?;

    let sync_local_flags =
        (MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0) as u32;
    let sync_flags = (MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0) as u32;

    for subtype in [MFVideoFormat_HEVC, MFVideoFormat_HEVC_ES] {
        for flags in [sync_local_flags, sync_flags] {
            let in_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };
            let mut pp_activate: *mut *mut c_void = std::ptr::null_mut();
            let mut count: u32 = 0;
            let hr = enum_ex(
                MFT_CATEGORY_VIDEO_DECODER,
                flags,
                &in_info,
                std::ptr::null(),
                &mut pp_activate,
                &mut count,
            );
            if hr.is_err() || pp_activate.is_null() || count == 0 {
                if !pp_activate.is_null() {
                    CoTaskMemFree(Some(pp_activate as *const c_void));
                }
                continue;
            }

            let mut activates = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let raw = *pp_activate.add(i);
                if !raw.is_null() {
                    activates.push(IMFActivate::from_raw(raw));
                }
            }
            CoTaskMemFree(Some(pp_activate as *const c_void));

            for act in activates {
                let Ok(mft) = act.ActivateObject::<IMFTransform>() else {
                    let _ = act.ShutdownObject();
                    continue;
                };
                if let Ok(attrs) = mft.GetAttributes() {
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, if low_latency { 1 } else { 0 });
                }

                // Prefer matching subtype first, then try alternate HEVC subtype.
                // Microsoft's HEVCVideoExtension requires an initial MF_MT_FRAME_SIZE hint
                // before advertising NV12 output types; it dynamically updates to the real
                // stream size (e.g. 640x360, 1080p, 4K) on MF_E_TRANSFORM_STREAM_CHANGE.
                let mut configured_sub = None;
                for try_sub in [subtype, MFVideoFormat_HEVC_ES, MFVideoFormat_HEVC] {
                    let Ok(in_type) = dyn_create_media_type(api) else {
                        continue;
                    };
                    if in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_err()
                        || in_type.SetGUID(&MF_MT_SUBTYPE, &try_sub).is_err()
                    {
                        continue;
                    }
                    if try_sub == MFVideoFormat_HEVC {
                        let _ = in_type.SetUINT64(&MF_MT_FRAME_SIZE, (1920u64 << 32) | 1080u64);
                    }
                    if mft.SetInputType(0, &in_type, 0).is_ok() {
                        configured_sub = Some(try_sub);
                        break;
                    }
                }

                if let Some(sub_ok) = configured_sub {
                    return Ok((mft, act, sub_ok));
                }
                let _ = act.ShutdownObject();
            }
        }
    }

    Err(
        "Máy chưa có bộ giải mã H.265/HEVC. Trên Windows 10/11 hãy cài 'HEVC Video Extensions' từ Microsoft Store, hoặc đổi codec camera sang H.264. (Windows 7 không tích hợp sẵn H.265.)"
            .to_string(),
    )
}

impl H264MfDecoder {
    pub fn new() -> Result<Self, String> {
        Self::new_for_codec(VideoCodec::H264)
    }

    pub fn new_for_codec(codec: VideoCodec) -> Result<Self, String> {
        Self::new_for_codec_with_low_latency(codec, true)
    }

    pub fn new_with_low_latency(low_latency: bool) -> Result<Self, String> {
        Self::new_for_codec_with_low_latency(VideoCodec::H264, low_latency)
    }

    pub fn new_for_codec_with_low_latency(
        codec: VideoCodec,
        low_latency: bool,
    ) -> Result<Self, String> {
        let api = load_mfplat()?;
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_err() && hr != RPC_E_CHANGED_MODE {
                return Err(format!("CoInitializeEx thất bại: {hr:?}"));
            }

            let hr_mf = (api.mf_startup)(MF_VERSION, MFSTARTUP_LITE);
            if hr_mf.is_err() {
                return Err(format!("MFStartup thất bại: {hr_mf:?}"));
            }

            let (mft, activate) = match codec {
                VideoCodec::H264 => {
                    let mft: IMFTransform =
                        CoCreateInstance(&CLSID_MS_H264_DECODER_MFT, None, CLSCTX_INPROC_SERVER)
                            .map_err(|e| {
                                format!(
                                    "Không khởi tạo được bộ giải mã H.264 Windows (msmpeg2vdec.dll): {e}"
                                )
                            })?;

                    if let Ok(attrs) = mft.GetAttributes() {
                        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, if low_latency { 1 } else { 0 });
                    }

                    let in_type = dyn_create_media_type(api)?;
                    in_type
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                        .map_err(|e| format!("SetGUID major input thất bại: {e}"))?;
                    in_type
                        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                        .map_err(|e| format!("SetGUID H264 input thất bại: {e}"))?;
                    mft.SetInputType(0, &in_type, 0)
                        .map_err(|e| format!("SetInputType H264 thất bại: {e}"))?;
                    (mft, None)
                }
                VideoCodec::H265 => {
                    let (mft, act, _sub) = activate_hevc_mft(api, low_latency)?;
                    (mft, Some(act))
                }
            };

            let mut decoder = Self {
                api,
                codec,
                activate,
                mft,
                coded_width: 0,
                coded_height: 0,
                display_width: 0,
                display_height: 0,
                stride: 0,
                crop_x: 0,
                crop_y: 0,
                min_output_buf_size: 1920 * 1088 * 2,
                caller_provides_samples: true,
                output_configured: false,
                sample_time_100ns: 0,
                reusable_out: None,
            };

            match decoder.negotiate_output_type() {
                Ok(()) => decoder.output_configured = true,
                Err(_e) if codec == VideoCodec::H265 => {
                    // Microsoft's HEVCVideoExtension MFT defers output type negotiation until
                    // VPS/SPS arrive via ProcessInput (triggering MF_E_TRANSFORM_STREAM_CHANGE).
                    decoder.output_configured = false;
                }
                Err(e) => return Err(e),
            }

            let _ = decoder
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = decoder
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            Ok(decoder)
        }
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    unsafe fn negotiate_output_type(&mut self) -> Result<(), String> {
        let mut selected: Option<IMFMediaType> = None;
        for idx in 0..32u32 {
            match self.mft.GetOutputAvailableType(0, idx) {
                Ok(t) => {
                    if let Ok(sub) = t.GetGUID(&MF_MT_SUBTYPE) {
                        if sub == MFVideoFormat_NV12 {
                            selected = Some(t);
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }

        let out_type = match selected {
            Some(t) => t,
            None => {
                let t = dyn_create_media_type(self.api)?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| format!("SetGUID major output thất bại: {e}"))?;
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                    .map_err(|e| format!("SetGUID NV12 output thất bại: {e}"))?;
                t
            }
        };

        self.mft
            .SetOutputType(0, &out_type, 0)
            .map_err(|e| format!("SetOutputType NV12 thất bại: {e}"))?;
        self.output_configured = true;

        if let Ok(current) = self.mft.GetOutputCurrentType(0) {
            self.update_format_from_media_type(&current);
        } else {
            self.update_format_from_media_type(&out_type);
        }

        if let Ok(info) = self.mft.GetOutputStreamInfo(0) {
            let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32;
            let can_provide = MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
            self.caller_provides_samples = (info.dwFlags & (provides | can_provide)) == 0;
            if info.cbSize > 0 {
                self.min_output_buf_size = info.cbSize;
            } else if self.coded_width > 0 && self.coded_height > 0 {
                let s = self.stride.unsigned_abs().max(self.coded_width);
                self.min_output_buf_size = s * self.coded_height * 3 / 2;
            }
        }

        Ok(())
    }

    unsafe fn update_format_from_media_type(&mut self, mt: &IMFMediaType) {
        if let Ok(packed) = mt.GetUINT64(&MF_MT_FRAME_SIZE) {
            let w = (packed >> 32) as u32;
            let h = (packed & 0xFFFF_FFFF) as u32;
            if w > 0 && h > 0 {
                self.coded_width = w;
                self.coded_height = h;
            }
        }

        self.stride = match mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
            Ok(raw) => raw as i32,
            Err(_) => self.coded_width as i32,
        };
        if self.stride == 0 {
            self.stride = self.coded_width as i32;
        }

        // Query display crop aperture (important for 1920x1088 -> 1920x1080)
        let mut area_bytes = [0u8; std::mem::size_of::<MFVideoArea>()];
        if mt
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area_bytes, None)
            .is_ok()
        {
            let area: MFVideoArea =
                std::ptr::read_unaligned(area_bytes.as_ptr() as *const MFVideoArea);
            if area.Area.cx > 0 && area.Area.cy > 0 {
                self.crop_x = area.OffsetX.value.max(0) as u32;
                self.crop_y = area.OffsetY.value.max(0) as u32;
                self.display_width =
                    (area.Area.cx as u32).min(self.coded_width.saturating_sub(self.crop_x));
                self.display_height =
                    (area.Area.cy as u32).min(self.coded_height.saturating_sub(self.crop_y));
                return;
            }
        }

        self.crop_x = 0;
        self.crop_y = 0;
        self.display_width = self.coded_width;
        self.display_height = if self.coded_height == 1088 {
            1080
        } else {
            self.coded_height
        };
    }

    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Vec<DecodedFrame>, String> {
        self.decode_with_options(annex_b, true)
            .map(|(frames, _)| frames)
    }

    pub fn decode_with_options(
        &mut self,
        annex_b: &[u8],
        extract_bgra: bool,
    ) -> Result<(Vec<DecodedFrame>, Option<(u32, u32)>), String> {
        if annex_b.is_empty() {
            return Ok((Vec::new(), None));
        }

        unsafe {
            let in_buf = dyn_create_memory_buffer(self.api, annex_b.len() as u32)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            in_buf
                .Lock(&mut ptr, None, None)
                .map_err(|e| format!("Lock input buffer thất bại: {e}"))?;
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr, annex_b.len());
            let _ = in_buf.Unlock();
            in_buf
                .SetCurrentLength(annex_b.len() as u32)
                .map_err(|e| format!("SetCurrentLength thất bại: {e}"))?;

            let sample = dyn_create_sample(self.api)?;
            sample
                .AddBuffer(&in_buf)
                .map_err(|e| format!("AddBuffer input thất bại: {e}"))?;
            // Provide strictly monotonic 100ns presentation timestamps (approx 15fps step)
            const FRAME_DUR_100NS: i64 = 666_667;
            let _ = sample.SetSampleTime(self.sample_time_100ns);
            let _ = sample.SetSampleDuration(FRAME_DUR_100NS);
            self.sample_time_100ns += FRAME_DUR_100NS;

            if let Err(e) = self.mft.ProcessInput(0, &sample, 0) {
                let (mut frames, mut dims) = self.drain_output(extract_bgra)?;
                if self.mft.ProcessInput(0, &sample, 0).is_ok() {
                    let (more_frames, more_dims) = self.drain_output(extract_bgra)?;
                    frames.extend(more_frames);
                    if more_dims.is_some() {
                        dims = more_dims;
                    }
                    return Ok((frames, dims));
                }
                return Err(format!("ProcessInput thất bại: {e}"));
            }

            self.drain_output(extract_bgra)
        }
    }

    unsafe fn drain_output(
        &mut self,
        extract_bgra: bool,
    ) -> Result<(Vec<DecodedFrame>, Option<(u32, u32)>), String> {
        let mut frames = Vec::new();
        let mut produced_dims: Option<(u32, u32)> = None;
        let mut status = 0u32;

        for _ in 0..16 {
            let out_sample = if self.caller_provides_samples {
                let coded_est = self
                    .coded_width
                    .saturating_mul(self.coded_height)
                    .saturating_mul(2);
                let alloc_size = if coded_est > 0 {
                    self.min_output_buf_size.max(coded_est)
                } else {
                    self.min_output_buf_size.max(1920 * 1088 * 2)
                };

                let needs_new = match self.reusable_out {
                    Some((_, _, cap)) => cap < alloc_size,
                    None => true,
                };
                if needs_new {
                    let s = dyn_create_sample(self.api)?;
                    let b = dyn_create_memory_buffer(self.api, alloc_size)?;
                    s.AddBuffer(&b)
                        .map_err(|e| format!("AddBuffer output thất bại: {e}"))?;
                    self.reusable_out = Some((s, b, alloc_size));
                }

                let (s, b, _) = self.reusable_out.as_ref().unwrap();
                let _ = b.SetCurrentLength(0);
                Some(s.clone())
            } else {
                None
            };

            let mut output_buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(out_sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];

            let res = self.mft.ProcessOutput(0, &mut output_buffers, &mut status);

            let produced_sample = std::mem::ManuallyDrop::take(&mut output_buffers[0].pSample);
            let _events = std::mem::ManuallyDrop::take(&mut output_buffers[0].pEvents);

            match res {
                Ok(()) => {
                    const MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE: u32 = 0x0000_0300;
                    if (output_buffers[0].dwStatus & MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE) == 0 {
                        if let Some(sample) = produced_sample {
                            if extract_bgra {
                                if let Some(frame) = self.extract_bgra_from_sample(&sample) {
                                    produced_dims = Some((frame.width, frame.height));
                                    frames.push(frame);
                                }
                            } else {
                                let has_data = sample
                                    .ConvertToContiguousBuffer()
                                    .ok()
                                    .and_then(|b| b.GetCurrentLength().ok())
                                    .unwrap_or(0)
                                    > 0;
                                if has_data && self.display_width > 0 && self.display_height > 0 {
                                    produced_dims = Some((self.display_width, self.display_height));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    let code: HRESULT = e.code();
                    if code == MF_E_TRANSFORM_NEED_MORE_INPUT {
                        break;
                    } else if code == MF_E_TRANSFORM_STREAM_CHANGE {
                        self.negotiate_output_type()?;
                        continue;
                    } else if !self.output_configured {
                        // Try negotiating output type now that input headers were supplied
                        if self.negotiate_output_type().is_ok() {
                            continue;
                        }
                        break;
                    } else {
                        return Err(format!("ProcessOutput thất bại: {e} ({code:?})"));
                    }
                }
            }
        }

        Ok((frames, produced_dims))
    }

    unsafe fn extract_bgra_from_sample(&self, sample: &IMFSample) -> Option<DecodedFrame> {
        let buf = sample.ConvertToContiguousBuffer().ok()?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut cur_len)).ok()?;
        if cur_len == 0 {
            let _ = buf.Unlock();
            return None;
        }

        let data = slice::from_raw_parts(ptr, cur_len as usize);
        // Skip uninitialized all-zero dummy output buffers that CMSH264DecoderMFT can emit
        // around multi-slice 1080p IDR transitions (real limited-range black has Y >= 16).
        let y_len = (self.stride.unsigned_abs().max(self.coded_width) as usize)
            .saturating_mul(self.coded_height as usize)
            .min(data.len());
        let all_zero_y = y_len > 0 && data[..y_len].iter().step_by(257).all(|&b| b == 0);
        let frame = if all_zero_y {
            None
        } else {
            nv12_to_bgra(
                data,
                self.coded_width,
                self.coded_height,
                self.stride,
                self.crop_x,
                self.crop_y,
                self.display_width,
                self.display_height,
            )
        };

        let _ = buf.Unlock();
        frame
    }
}

#[allow(clippy::too_many_arguments)]
fn nv12_to_bgra(
    data: &[u8],
    coded_w: u32,
    coded_h: u32,
    raw_stride: i32,
    crop_x: u32,
    crop_y: u32,
    disp_w: u32,
    disp_h: u32,
) -> Option<DecodedFrame> {
    if disp_w == 0 || disp_h == 0 || coded_w == 0 || coded_h == 0 {
        return None;
    }

    let stride = raw_stride.unsigned_abs().max(coded_w) as usize;
    let coded_h_usize = coded_h as usize;
    let uv_plane_offset = stride * coded_h_usize;

    let out_w = disp_w as usize;
    let out_h = disp_h as usize;
    let cx = crop_x as usize;
    let cy = crop_y as usize;

    let required_bytes = uv_plane_offset + stride * (coded_h_usize / 2);
    if data.len() < uv_plane_offset || data.len() < required_bytes.saturating_sub(stride) {
        return None;
    }

    let sx_end = cx + out_w;
    let uv_end = ((cx + out_w.saturating_sub(1)) & !1) + 2;
    let mut bgra = vec![0u8; out_w * out_h * 4];
    for y in 0..out_h {
        let src_y_row = (y + cy) * stride;
        let src_uv_row = uv_plane_offset + ((y + cy) / 2) * stride;
        if src_y_row + sx_end > data.len() || src_uv_row + uv_end > data.len() {
            break;
        }
        let y_slice = &data[src_y_row..src_y_row + sx_end];
        let uv_slice = &data[src_uv_row..src_uv_row + uv_end];
        let dst_row = y * out_w * 4;
        let dst_slice = &mut bgra[dst_row..dst_row + out_w * 4];

        for x in 0..out_w {
            let sx = x + cx;
            let y_val = y_slice[sx] as i32;
            let uv_base = sx & !1;
            let u_val = uv_slice[uv_base] as i32 - 128;
            let v_val = uv_slice[uv_base + 1] as i32 - 128;

            // Fast integer BT.601 limited-range YUV -> BGR (Win32 32-bit DIB order)
            let c = (y_val - 16).max(0) * 298;
            let r = (c + 409 * v_val + 128) >> 8;
            let g = (c - 100 * u_val - 208 * v_val + 128) >> 8;
            let b = (c + 516 * u_val + 128) >> 8;

            let d = x * 4;
            dst_slice[d] = b.clamp(0, 255) as u8;
            dst_slice[d + 1] = g.clamp(0, 255) as u8;
            dst_slice[d + 2] = r.clamp(0, 255) as u8;
            dst_slice[d + 3] = 255;
        }
    }

    Some(DecodedFrame {
        width: disp_w,
        height: disp_h,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decode_with_options_empty_input() {
        if let Ok(mut decoder) = H264MfDecoder::new() {
            let (frames_skip, dims_skip) = decoder.decode_with_options(&[], false).unwrap();
            assert!(frames_skip.is_empty());
            assert!(dims_skip.is_none());

            let (frames_extract, dims_extract) = decoder.decode_with_options(&[], true).unwrap();
            assert!(frames_extract.is_empty());
            assert!(dims_extract.is_none());
        }
    }
}
