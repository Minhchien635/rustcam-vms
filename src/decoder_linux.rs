use crate::decoder::{acquire_pooled_bgra, yuv_to_bgra_pixel, BgraPool, DecodedFrame};
use crate::rtsp::VideoCodec;
use std::ffi::c_void;
use std::slice;
use std::sync::{Arc, Mutex};

type RustCamFrameCallback = extern "C" fn(
    user_data: *mut c_void,
    y_plane: *const u8,
    y_stride: i32,
    u_plane: *const u8,
    u_stride: i32,
    v_plane: *const u8,
    v_stride: i32,
    is_nv12: i32,
    width: i32,
    height: i32,
);

extern "C" {
    fn rc_dec_create(codec_is_hevc: i32, low_latency: i32) -> *mut c_void;
    fn rc_dec_destroy(dec: *mut c_void);
    fn rc_dec_decode_au(
        dec: *mut c_void,
        data: *const u8,
        len: usize,
        cb: Option<RustCamFrameCallback>,
        user_data: *mut c_void,
        out_w: *mut i32,
        out_h: *mut i32,
    ) -> i32;
}

struct CallbackCtx<'a> {
    target_wh: Option<(u32, u32)>,
    pool: &'a BgraPool,
    frames: Vec<DecodedFrame>,
}

fn choose_scale(disp_w: u32, disp_h: u32, target_wh: (u32, u32)) -> usize {
    let (max_w, max_h) = target_wh;
    if max_w > 0 && max_h > 0 {
        if disp_w >= max_w.saturating_mul(4)
            && disp_h >= max_h.saturating_mul(4)
            && disp_w >= 640
            && disp_h >= 360
        {
            4
        } else if disp_w >= max_w.saturating_mul(2)
            && disp_h >= max_h.saturating_mul(2)
            && disp_w >= 320
            && disp_h >= 180
        {
            2
        } else {
            1
        }
    } else {
        1
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn convert_nv12_strided(
    y_plane: *const u8,
    y_stride: usize,
    uv_plane: *const u8,
    uv_stride: usize,
    width: usize,
    height: usize,
    target_wh: (u32, u32),
    pool: &BgraPool,
) -> Option<DecodedFrame> {
    let scale = choose_scale(width as u32, height as u32, target_wh);
    let out_w = width / scale;
    let out_h = height / scale;
    if out_w == 0 || out_h == 0 {
        return None;
    }

    let y_data = slice::from_raw_parts(y_plane, y_stride.saturating_mul(height));
    let uv_rows = (height + 1) / 2;
    let uv_data = slice::from_raw_parts(uv_plane, uv_stride.saturating_mul(uv_rows));

    let needed = out_w * out_h * 4;
    let mut bgra = acquire_pooled_bgra(Some(pool), needed);
    let (c_rv, c_gu, c_gv, c_bu) = if height >= 720 {
        (459i32, -55i32, -136i32, 541i32)
    } else {
        (409i32, -100i32, -208i32, 516i32)
    };

    for oy in 0..out_h {
        let sy = oy * scale;
        let y_row = &y_data[sy * y_stride..];
        let uv_row = &uv_data[(sy / 2) * uv_stride..];
        let dst_slice = &mut bgra[oy * out_w * 4..(oy + 1) * out_w * 4];
        for (ox, dst_px) in dst_slice.chunks_exact_mut(4).enumerate() {
            let sx = ox * scale;
            let y_val = if scale == 2 && sy + 1 < height && sx + 1 < width {
                let y1_row = &y_data[(sy + 1) * y_stride..];
                (y_row[sx] as i32
                    + y_row[sx + 1] as i32
                    + y1_row[sx] as i32
                    + y1_row[sx + 1] as i32
                    + 2)
                    >> 2
            } else {
                y_row[sx] as i32
            };
            let uv_idx = sx & !1;
            let u_val = uv_row[uv_idx] as i32 - 128;
            let v_val = uv_row[uv_idx + 1] as i32 - 128;
            yuv_to_bgra_pixel(
                dst_px,
                y_val,
                c_rv * v_val + 128,
                c_gu * u_val + c_gv * v_val + 128,
                c_bu * u_val + 128,
            );
        }
    }

    Some(DecodedFrame::with_pool(
        out_w as u32,
        out_h as u32,
        bgra,
        Some(pool.clone()),
    ))
}

#[allow(clippy::too_many_arguments)]
unsafe fn convert_yuv420p_strided(
    y_plane: *const u8,
    y_stride: usize,
    u_plane: *const u8,
    u_stride: usize,
    v_plane: *const u8,
    v_stride: usize,
    width: usize,
    height: usize,
    target_wh: (u32, u32),
    pool: &BgraPool,
) -> Option<DecodedFrame> {
    let scale = choose_scale(width as u32, height as u32, target_wh);
    let out_w = width / scale;
    let out_h = height / scale;
    if out_w == 0 || out_h == 0 {
        return None;
    }

    let y_data = slice::from_raw_parts(y_plane, y_stride.saturating_mul(height));
    let uv_rows = (height + 1) / 2;
    let u_data = slice::from_raw_parts(u_plane, u_stride.saturating_mul(uv_rows));
    let v_data = slice::from_raw_parts(v_plane, v_stride.saturating_mul(uv_rows));

    let needed = out_w * out_h * 4;
    let mut bgra = acquire_pooled_bgra(Some(pool), needed);
    let (c_rv, c_gu, c_gv, c_bu) = if height >= 720 {
        (459i32, -55i32, -136i32, 541i32)
    } else {
        (409i32, -100i32, -208i32, 516i32)
    };

    if scale == 1 {
        for oy in 0..out_h {
            let y_row = &y_data[oy * y_stride..];
            let u_row = &u_data[(oy / 2) * u_stride..];
            let v_row = &v_data[(oy / 2) * v_stride..];
            let dst_slice = &mut bgra[oy * out_w * 4..(oy + 1) * out_w * 4];
            let pairs = out_w / 2;
            for (ix, dst_pair) in dst_slice[..pairs * 8].chunks_exact_mut(8).enumerate() {
                let u_val = u_row[ix] as i32 - 128;
                let v_val = v_row[ix] as i32 - 128;
                let r_uv = c_rv * v_val + 128;
                let g_uv = c_gu * u_val + c_gv * v_val + 128;
                let b_uv = c_bu * u_val + 128;
                yuv_to_bgra_pixel(&mut dst_pair[0..4], y_row[ix * 2] as i32, r_uv, g_uv, b_uv);
                yuv_to_bgra_pixel(
                    &mut dst_pair[4..8],
                    y_row[ix * 2 + 1] as i32,
                    r_uv,
                    g_uv,
                    b_uv,
                );
            }
            if (out_w & 1) != 0 {
                let x = out_w - 1;
                let u_val = u_row[x / 2] as i32 - 128;
                let v_val = v_row[x / 2] as i32 - 128;
                yuv_to_bgra_pixel(
                    &mut dst_slice[x * 4..x * 4 + 4],
                    y_row[x] as i32,
                    c_rv * v_val + 128,
                    c_gu * u_val + c_gv * v_val + 128,
                    c_bu * u_val + 128,
                );
            }
        }
    } else if scale == 2 {
        for oy in 0..out_h {
            let sy = oy * 2;
            let y0 = &y_data[sy * y_stride..];
            let y1 = &y_data[(sy + 1) * y_stride..];
            let u_row = &u_data[(sy / 2) * u_stride..];
            let v_row = &v_data[(sy / 2) * v_stride..];
            let dst_slice = &mut bgra[oy * out_w * 4..(oy + 1) * out_w * 4];
            for (ox, dst_px) in dst_slice.chunks_exact_mut(4).enumerate() {
                let sx = ox * 2;
                let y_avg = (y0[sx] as i32 + y0[sx + 1] as i32 + y1[sx] as i32 + y1[sx + 1] as i32 + 2) >> 2;
                let u_val = u_row[ox] as i32 - 128;
                let v_val = v_row[ox] as i32 - 128;
                yuv_to_bgra_pixel(
                    dst_px,
                    y_avg,
                    c_rv * v_val + 128,
                    c_gu * u_val + c_gv * v_val + 128,
                    c_bu * u_val + 128,
                );
            }
        }
    } else {
        for oy in 0..out_h {
            let sy = oy * 4;
            let y0 = &y_data[sy * y_stride..];
            let y1 = &y_data[(sy + 1) * y_stride..];
            let y2 = &y_data[(sy + 2) * y_stride..];
            let y3 = &y_data[(sy + 3) * y_stride..];
            let u0 = &u_data[(sy / 2) * u_stride..];
            let u1 = &u_data[(sy / 2 + 1) * u_stride..];
            let v0 = &v_data[(sy / 2) * v_stride..];
            let v1 = &v_data[(sy / 2 + 1) * v_stride..];
            let dst_slice = &mut bgra[oy * out_w * 4..(oy + 1) * out_w * 4];
            for (ox, dst_px) in dst_slice.chunks_exact_mut(4).enumerate() {
                let sx = ox * 4;
                let y_avg = (y0[sx] as i32
                    + y0[sx + 2] as i32
                    + y1[sx + 1] as i32
                    + y1[sx + 3] as i32
                    + y2[sx] as i32
                    + y2[sx + 2] as i32
                    + y3[sx + 1] as i32
                    + y3[sx + 3] as i32
                    + 4)
                    >> 3;
                let ux = ox * 2;
                let u_val = ((u0[ux] as i32 + u0[ux + 1] as i32 + u1[ux] as i32 + u1[ux + 1] as i32 + 2) >> 2) - 128;
                let v_val = ((v0[ux] as i32 + v0[ux + 1] as i32 + v1[ux] as i32 + v1[ux + 1] as i32 + 2) >> 2) - 128;
                yuv_to_bgra_pixel(
                    dst_px,
                    y_avg,
                    c_rv * v_val + 128,
                    c_gu * u_val + c_gv * v_val + 128,
                    c_bu * u_val + 128,
                );
            }
        }
    }

    Some(DecodedFrame::with_pool(
        out_w as u32,
        out_h as u32,
        bgra,
        Some(pool.clone()),
    ))
}

extern "C" fn on_decoded_frame(
    user_data: *mut c_void,
    y_plane: *const u8,
    y_stride: i32,
    u_plane: *const u8,
    u_stride: i32,
    v_plane: *const u8,
    v_stride: i32,
    is_nv12: i32,
    width: i32,
    height: i32,
) {
    if user_data.is_null() || y_plane.is_null() || u_plane.is_null() || width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let ctx = &mut *(user_data as *mut CallbackCtx<'_>);
        let Some(target_wh) = ctx.target_wh else {
            return;
        };
        let frame = if is_nv12 != 0 {
            convert_nv12_strided(
                y_plane,
                y_stride.max(width) as usize,
                u_plane,
                u_stride.max(width) as usize,
                width as usize,
                height as usize,
                target_wh,
                ctx.pool,
            )
        } else if !v_plane.is_null() {
            convert_yuv420p_strided(
                y_plane,
                y_stride.max(width) as usize,
                u_plane,
                u_stride.max((width + 1) / 2) as usize,
                v_plane,
                v_stride.max((width + 1) / 2) as usize,
                width as usize,
                height as usize,
                target_wh,
                ctx.pool,
            )
        } else {
            None
        };
        if let Some(f) = frame {
            ctx.frames.push(f);
        }
    }
}

pub struct H264MfDecoder {
    raw: *mut c_void,
    codec: VideoCodec,
    bgra_pool: BgraPool,
}

// Each H264MfDecoder owns its independent FFmpeg AVCodecContext with thread_count=1.
unsafe impl Send for H264MfDecoder {}

impl H264MfDecoder {
    pub fn new() -> Result<Self, String> {
        Self::new_for_codec_with_low_latency(VideoCodec::H264, true)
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
        let is_hevc = i32::from(codec == VideoCodec::H265);
        let raw = unsafe { rc_dec_create(is_hevc, i32::from(low_latency)) };
        if raw.is_null() {
            return Err(format!(
                "Không khởi tạo được bộ giải mã FFmpeg (libavcodec) cho {}.",
                codec.label()
            ));
        }
        Ok(Self {
            raw,
            codec,
            bgra_pool: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Vec<DecodedFrame>, String> {
        self.decode_with_target(annex_b, Some((0, 0)))
            .map(|(frames, _)| frames)
    }

    pub fn decode_with_options(
        &mut self,
        annex_b: &[u8],
        extract_bgra: bool,
    ) -> Result<(Vec<DecodedFrame>, Option<(u32, u32)>), String> {
        let target = if extract_bgra { Some((0, 0)) } else { None };
        self.decode_with_target(annex_b, target)
    }

    pub fn decode_with_target(
        &mut self,
        annex_b: &[u8],
        extract_target: Option<(u32, u32)>,
    ) -> Result<(Vec<DecodedFrame>, Option<(u32, u32)>), String> {
        if annex_b.is_empty() {
            return Ok((Vec::new(), None));
        }

        let mut ctx = CallbackCtx {
            target_wh: extract_target,
            pool: &self.bgra_pool,
            frames: Vec::new(),
        };
        let mut out_w: i32 = 0;
        let mut out_h: i32 = 0;
        let ret = unsafe {
            rc_dec_decode_au(
                self.raw,
                annex_b.as_ptr(),
                annex_b.len(),
                if extract_target.is_some() {
                    Some(on_decoded_frame)
                } else {
                    None
                },
                &mut ctx as *mut CallbackCtx<'_> as *mut c_void,
                &mut out_w,
                &mut out_h,
            )
        };
        if ret < 0 {
            return Err(format!("FFmpeg giải mã {} thất bại (mã lỗi {ret}).", self.codec.label()));
        }
        let dims = if out_w > 0 && out_h > 0 {
            Some((out_w as u32, out_h as u32))
        } else {
            None
        };
        Ok((ctx.frames, dims))
    }
}

impl Drop for H264MfDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                rc_dec_destroy(self.raw);
            }
            self.raw = std::ptr::null_mut();
        }
    }
}
