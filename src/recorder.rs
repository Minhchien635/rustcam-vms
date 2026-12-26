use crate::config::sanitize_filename;
use crate::decoder::DecodedFrame;
use crate::rtsp::VideoCodec;
use chrono::Local;
use std::fs::{self, File};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub fn save_snapshot(frame: &DecodedFrame, cam_name: &str, dir: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Không tạo được thư mục {dir}: {e}"))?;
    let ts = Local::now().format("%Y%m%d_%H%M%S");
    let safe_name = sanitize_filename(cam_name);
    let path = Path::new(dir).join(format!("{safe_name}_{ts}.png"));

    let pixel_count = (frame.width as usize) * (frame.height as usize);
    if frame.bgra.len() < pixel_count * 4 {
        return Err("Dữ liệu khung hình không khớp kích thước".to_string());
    }

    // Convert BGRA -> RGB24 for compact PNG output
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in frame.bgra.chunks_exact(4).take(pixel_count) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }

    let file = File::create(&path)
        .map_err(|e| format!("Không tạo được file ảnh {}: {e}", path.display()))?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| format!("Lỗi ghi header PNG: {e}"))?;
    png_writer
        .write_image_data(&rgb)
        .map_err(|e| format!("Lỗi ghi dữ liệu PNG: {e}"))?;
    Ok(path)
}

pub fn load_png_as_bgra(path: &Path) -> Result<DecodedFrame, String> {
    let file = File::open(path)
        .map_err(|e| format!("Không mở được file ảnh {}: {e}", path.display()))?;
    let decoder = png::Decoder::new(file);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("Lỗi đọc thông tin PNG: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("Lỗi giải mã PNG: {e}"))?;
    let bytes = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize) * (info.height as usize);
    let mut bgra = Vec::with_capacity(pixel_count * 4);

    match info.color_type {
        png::ColorType::Rgb => {
            for px in bytes.chunks_exact(3) {
                bgra.push(px[2]);
                bgra.push(px[1]);
                bgra.push(px[0]);
                bgra.push(255);
            }
        }
        png::ColorType::Rgba => {
            for px in bytes.chunks_exact(4) {
                bgra.push(px[2]);
                bgra.push(px[1]);
                bgra.push(px[0]);
                bgra.push(px[3]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in bytes {
                bgra.push(g);
                bgra.push(g);
                bgra.push(g);
                bgra.push(255);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in bytes.chunks_exact(2) {
                bgra.push(px[0]);
                bgra.push(px[0]);
                bgra.push(px[0]);
                bgra.push(px[1]);
            }
        }
        other => {
            return Err(format!("Định dạng màu PNG chưa hỗ trợ: {other:?}"));
        }
    }

    Ok(DecodedFrame::new(info.width, info.height, bgra))
}

const MP4_WRITE_BUF_CAPACITY: usize = 256 * 1024;

/// Dependency-free ISO-BMFF (.mp4) single-track H.264 (`avc1`) & H.265 (`hvc1`) recorder.
/// Buffers disk writes in 256 KB blocks via `BufWriter`, supports recordings > 4 GB (`co64`),
/// and writes `moov` cleanly on `finish()` for Windows Media Player, Movies & TV, and VLC.
pub struct Mp4H264Recorder {
    writer: BufWriter<File>,
    pub path: PathBuf,
    codec: VideoCodec,
    free_box_offset: u64,
    mdat_size_offset: u64,
    width: u16,
    height: u16,
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    sample_sizes: Vec<u32>,
    sample_offsets: Vec<u64>,
    sample_deltas: Vec<u32>,
    sync_samples: Vec<u32>,
    sample_scratch: Vec<u8>,
    last_rtp_ts: Option<u32>,
    started_with_idr: bool,
    current_offset: u64,
    finished: bool,
}

impl Mp4H264Recorder {
    pub fn start(cam_name: &str, dir: &str, width: u32, height: u32) -> Result<Self, String> {
        Self::start_for_codec(cam_name, dir, width, height, VideoCodec::H264)
    }

    pub fn start_for_codec(
        cam_name: &str,
        dir: &str,
        width: u32,
        height: u32,
        codec: VideoCodec,
    ) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("Không tạo được thư mục {dir}: {e}"))?;
        let ts = Local::now().format("%Y%m%d_%H%M%S");
        let safe_name = sanitize_filename(cam_name);
        let path = Path::new(dir).join(format!("{safe_name}_{ts}.mp4"));
        Self::start_at_path_for_codec(path, width, height, codec)
    }

    pub fn start_at_path(path: PathBuf, width: u32, height: u32) -> Result<Self, String> {
        Self::start_at_path_for_codec(path, width, height, VideoCodec::H264)
    }

    pub fn start_at_path_for_codec(
        path: PathBuf,
        width: u32,
        height: u32,
        codec: VideoCodec,
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Không tạo được thư mục ghi hình: {e}"))?;
            }
        }
        let file = File::create(&path)
            .map_err(|e| format!("Không tạo được file ghi hình {}: {e}", path.display()))?;
        let mut writer = BufWriter::with_capacity(MP4_WRITE_BUF_CAPACITY, file);

        // Write ftyp box
        let mut ftyp = Vec::with_capacity(32);
        ftyp.extend_from_slice(b"isom");
        ftyp.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        match codec {
            VideoCodec::H264 => ftyp.extend_from_slice(b"isomiso2avc1mp41"),
            VideoCodec::H265 => ftyp.extend_from_slice(b"isomiso2hvc1mp41"),
        }
        write_box(&mut writer, b"ftyp", &ftyp).map_err(|e| format!("Lỗi ghi ftyp box: {e}"))?;

        // Reserve an 8-byte `free` box right before the 8-byte `mdat` header.
        // Normal clips (< 4 GB) keep the classic 32-bit `mdat` + `stco` layout;
        // clips exceeding 4 GB coalesce `[free][mdat]` into a 16-byte 64-bit `mdat` header
        // in-place on `finish()` without shifting payload offsets.
        let free_box_offset = writer
            .stream_position()
            .map_err(|e| format!("Lỗi lấy vị trí file: {e}"))?;
        writer
            .write_all(&8u32.to_be_bytes())
            .and_then(|_| writer.write_all(b"free"))
            .map_err(|e| format!("Lỗi ghi free box: {e}"))?;

        let mdat_size_offset = free_box_offset + 8;
        writer
            .write_all(&0u32.to_be_bytes())
            .and_then(|_| writer.write_all(b"mdat"))
            .map_err(|e| format!("Lỗi ghi mdat header: {e}"))?;
        let mdat_data_start = mdat_size_offset + 8;

        Ok(Self {
            writer,
            path,
            codec,
            free_box_offset,
            mdat_size_offset,
            width: width.max(352) as u16,
            height: height.max(240) as u16,
            vps: None,
            sps: None,
            pps: None,
            sample_sizes: Vec::new(),
            sample_offsets: Vec::new(),
            sample_deltas: Vec::new(),
            sync_samples: Vec::new(),
            sample_scratch: Vec::with_capacity(64 * 1024),
            last_rtp_ts: None,
            started_with_idr: false,
            current_offset: mdat_data_start,
            finished: false,
        })
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn update_dimensions(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.width = width as u16;
            self.height = height as u16;
        }
    }

    pub fn write_annex_b_frame(
        &mut self,
        annex_b: &[u8],
        rtp_ts: u32,
        fallback_sps: Option<&[u8]>,
        fallback_pps: Option<&[u8]>,
    ) -> Result<(), String> {
        self.write_annex_b_frame_ext(annex_b, rtp_ts, None, fallback_sps, fallback_pps)
    }

    pub fn write_annex_b_frame_ext(
        &mut self,
        annex_b: &[u8],
        rtp_ts: u32,
        fallback_vps: Option<&[u8]>,
        fallback_sps: Option<&[u8]>,
        fallback_pps: Option<&[u8]>,
    ) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        let nals = split_annex_b_nals(annex_b);
        if nals.is_empty() {
            return Ok(());
        }

        let mut is_idr = false;
        self.sample_scratch.clear();
        if self.sample_scratch.capacity() < annex_b.len() + 16 {
            self.sample_scratch
                .reserve(annex_b.len() + 16 - self.sample_scratch.capacity());
        }

        match self.codec {
            VideoCodec::H264 => {
                for nal in nals {
                    if nal.is_empty() {
                        continue;
                    }
                    let ntype = nal[0] & 0x1F;
                    match ntype {
                        7 => self.sps = Some(nal.to_vec()),
                        8 => self.pps = Some(nal.to_vec()),
                        9 => continue,
                        5 => is_idr = true,
                        _ => {}
                    }
                    if ntype != 7 && ntype != 8 {
                        let len = nal.len() as u32;
                        self.sample_scratch.extend_from_slice(&len.to_be_bytes());
                        self.sample_scratch.extend_from_slice(nal);
                    }
                }
            }
            VideoCodec::H265 => {
                for nal in nals {
                    if nal.len() < 2 {
                        continue;
                    }
                    let ntype = (nal[0] >> 1) & 0x3F;
                    match ntype {
                        32 => self.vps = Some(nal.to_vec()),
                        33 => self.sps = Some(nal.to_vec()),
                        34 => self.pps = Some(nal.to_vec()),
                        35 => continue, // AUD
                        16..=21 => is_idr = true,
                        _ => {}
                    }
                    // For `hvc1` sample entry, VPS/SPS/PPS reside in `hvcC` and VCL/SEI NALs go in `mdat`.
                    if ntype != 32 && ntype != 33 && ntype != 34 {
                        let len = nal.len() as u32;
                        self.sample_scratch.extend_from_slice(&len.to_be_bytes());
                        self.sample_scratch.extend_from_slice(nal);
                    }
                }
            }
        }

        if self.vps.is_none() {
            if let Some(v) = fallback_vps {
                self.vps = Some(v.to_vec());
            }
        }
        if self.sps.is_none() {
            if let Some(s) = fallback_sps {
                self.sps = Some(s.to_vec());
            }
        }
        if self.pps.is_none() {
            if let Some(p) = fallback_pps {
                self.pps = Some(p.to_vec());
            }
        }

        if self.sample_scratch.is_empty() || self.sample_scratch.len() > u32::MAX as usize {
            return Ok(());
        }

        if !self.started_with_idr {
            if is_idr && self.sps.is_some() && self.pps.is_some() {
                self.started_with_idr = true;
            } else {
                return Ok(());
            }
        }

        self.writer
            .write_all(&self.sample_scratch)
            .map_err(|e| format!("Lỗi ghi frame vào MP4: {e}"))?;

        let sample_len = self.sample_scratch.len() as u32;
        let sample_index_1based = (self.sample_sizes.len() + 1) as u32;
        self.sample_offsets.push(self.current_offset);
        self.sample_sizes.push(sample_len);
        if is_idr {
            self.sync_samples.push(sample_index_1based);
        }

        if let Some(prev_ts) = self.last_rtp_ts {
            let delta = rtp_ts.wrapping_sub(prev_ts);
            let clamped = if delta == 0 || delta > 90_000 * 5 {
                3600
            } else {
                delta
            };
            self.sample_deltas.push(clamped);
        }
        self.last_rtp_ts = Some(rtp_ts);
        self.current_offset += sample_len as u64;
        Ok(())
    }

    pub fn sample_count(&self) -> usize {
        self.sample_sizes.len()
    }

    pub fn finish(&mut self) -> Result<PathBuf, String> {
        if self.finished {
            return Ok(self.path.clone());
        }
        self.finished = true;

        self.writer
            .flush()
            .map_err(|e| format!("Lỗi flush dữ liệu mdat MP4: {e}"))?;

        let mdat_end = self.current_offset;
        let use_64bit = (mdat_end - self.mdat_size_offset) > (u32::MAX as u64)
            || mdat_end > (u32::MAX as u64);

        if use_64bit {
            // Coalesce [8-byte free][8-byte mdat] into a 16-byte 64-bit largesize mdat header
            let mdat_size_64 = mdat_end - self.free_box_offset;
            self.writer
                .seek(SeekFrom::Start(self.free_box_offset))
                .map_err(|e| format!("Lỗi seek mdat 64-bit: {e}"))?;
            self.writer
                .write_all(&1u32.to_be_bytes())
                .and_then(|_| self.writer.write_all(b"mdat"))
                .and_then(|_| self.writer.write_all(&mdat_size_64.to_be_bytes()))
                .map_err(|e| format!("Lỗi cập nhật mdat 64-bit size: {e}"))?;
        } else {
            let mdat_size_32 = (mdat_end - self.mdat_size_offset) as u32;
            self.writer
                .seek(SeekFrom::Start(self.mdat_size_offset))
                .map_err(|e| format!("Lỗi seek mdat: {e}"))?;
            self.writer
                .write_all(&mdat_size_32.to_be_bytes())
                .map_err(|e| format!("Lỗi cập nhật mdat size: {e}"))?;
        }

        self.writer
            .seek(SeekFrom::Start(mdat_end))
            .map_err(|e| format!("Lỗi seek cuối file MP4: {e}"))?;

        if !self.sample_sizes.is_empty() {
            while self.sample_deltas.len() < self.sample_sizes.len() {
                let last = self.sample_deltas.last().copied().unwrap_or(3600);
                self.sample_deltas.push(last);
            }
            let moov = self.build_moov_box(use_64bit);
            write_box(&mut self.writer, b"moov", &moov)
                .map_err(|e| format!("Lỗi ghi moov box: {e}"))?;
        }

        self.writer
            .flush()
            .map_err(|e| format!("Lỗi flush file MP4: {e}"))?;

        Ok(self.path.clone())
    }

    fn build_moov_box(&self, use_64bit_offsets: bool) -> Vec<u8> {
        let timescale: u32 = 90_000;
        let total_duration_u64: u64 = self.sample_deltas.iter().map(|&d| d as u64).sum();
        let dur_v1 = total_duration_u64 > (u32::MAX as u64);

        let mut moov = Vec::new();
        let mut mvhd = Vec::new();
        if dur_v1 {
            mvhd.extend_from_slice(&0x0100_0000u32.to_be_bytes()); // version 1
            mvhd.extend_from_slice(&0u64.to_be_bytes());
            mvhd.extend_from_slice(&0u64.to_be_bytes());
            mvhd.extend_from_slice(&timescale.to_be_bytes());
            mvhd.extend_from_slice(&total_duration_u64.to_be_bytes());
        } else {
            mvhd.extend_from_slice(&0u32.to_be_bytes());
            mvhd.extend_from_slice(&0u32.to_be_bytes());
            mvhd.extend_from_slice(&0u32.to_be_bytes());
            mvhd.extend_from_slice(&timescale.to_be_bytes());
            mvhd.extend_from_slice(&(total_duration_u64 as u32).to_be_bytes());
        }
        mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd.extend_from_slice(&0x0100u16.to_be_bytes());
        mvhd.extend_from_slice(&[0u8; 10]);
        write_identity_matrix(&mut mvhd);
        mvhd.extend_from_slice(&[0u8; 24]);
        mvhd.extend_from_slice(&2u32.to_be_bytes());
        append_box(&mut moov, b"mvhd", &mvhd);

        let mut trak = Vec::new();
        let mut tkhd = Vec::new();
        if dur_v1 {
            tkhd.extend_from_slice(&0x0100_0003u32.to_be_bytes());
            tkhd.extend_from_slice(&0u64.to_be_bytes());
            tkhd.extend_from_slice(&0u64.to_be_bytes());
            tkhd.extend_from_slice(&1u32.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes());
            tkhd.extend_from_slice(&total_duration_u64.to_be_bytes());
        } else {
            tkhd.extend_from_slice(&0x0000_0003u32.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes());
            tkhd.extend_from_slice(&1u32.to_be_bytes());
            tkhd.extend_from_slice(&0u32.to_be_bytes());
            tkhd.extend_from_slice(&(total_duration_u64 as u32).to_be_bytes());
        }
        tkhd.extend_from_slice(&[0u8; 8]);
        tkhd.extend_from_slice(&0u16.to_be_bytes());
        tkhd.extend_from_slice(&0u16.to_be_bytes());
        tkhd.extend_from_slice(&0u16.to_be_bytes());
        tkhd.extend_from_slice(&0u16.to_be_bytes());
        write_identity_matrix(&mut tkhd);
        tkhd.extend_from_slice(&((self.width as u32) << 16).to_be_bytes());
        tkhd.extend_from_slice(&((self.height as u32) << 16).to_be_bytes());
        append_box(&mut trak, b"tkhd", &tkhd);

        let mut mdia = Vec::new();
        let mut mdhd = Vec::new();
        if dur_v1 {
            mdhd.extend_from_slice(&0x0100_0000u32.to_be_bytes());
            mdhd.extend_from_slice(&0u64.to_be_bytes());
            mdhd.extend_from_slice(&0u64.to_be_bytes());
            mdhd.extend_from_slice(&timescale.to_be_bytes());
            mdhd.extend_from_slice(&total_duration_u64.to_be_bytes());
        } else {
            mdhd.extend_from_slice(&0u32.to_be_bytes());
            mdhd.extend_from_slice(&0u32.to_be_bytes());
            mdhd.extend_from_slice(&0u32.to_be_bytes());
            mdhd.extend_from_slice(&timescale.to_be_bytes());
            mdhd.extend_from_slice(&(total_duration_u64 as u32).to_be_bytes());
        }
        mdhd.extend_from_slice(&0x55C4u16.to_be_bytes());
        mdhd.extend_from_slice(&0u16.to_be_bytes());
        append_box(&mut mdia, b"mdhd", &mdhd);

        let mut hdlr = Vec::new();
        hdlr.extend_from_slice(&0u32.to_be_bytes());
        hdlr.extend_from_slice(&0u32.to_be_bytes());
        hdlr.extend_from_slice(b"vide");
        hdlr.extend_from_slice(&[0u8; 12]);
        hdlr.extend_from_slice(b"VideoHandler\0");
        append_box(&mut mdia, b"hdlr", &hdlr);

        let mut minf = Vec::new();
        let mut vmhd = Vec::new();
        vmhd.extend_from_slice(&1u32.to_be_bytes());
        vmhd.extend_from_slice(&[0u8; 8]);
        append_box(&mut minf, b"vmhd", &vmhd);

        let mut url_box = Vec::new();
        url_box.extend_from_slice(&1u32.to_be_bytes());
        let mut dref = Vec::new();
        dref.extend_from_slice(&0u32.to_be_bytes());
        dref.extend_from_slice(&1u32.to_be_bytes());
        append_box(&mut dref, b"url ", &url_box);
        let mut dinf = Vec::new();
        append_box(&mut dinf, b"dref", &dref);
        append_box(&mut minf, b"dinf", &dinf);

        let mut stbl = Vec::new();
        let mut stsd = Vec::new();
        stsd.extend_from_slice(&0u32.to_be_bytes());
        stsd.extend_from_slice(&1u32.to_be_bytes());
        match self.codec {
            VideoCodec::H264 => {
                let avc1 = self.build_avc1_box();
                append_box(&mut stsd, b"avc1", &avc1);
            }
            VideoCodec::H265 => {
                let hvc1 = self.build_hvc1_box();
                append_box(&mut stsd, b"hvc1", &hvc1);
            }
        }
        append_box(&mut stbl, b"stsd", &stsd);

        let mut stts_entries: Vec<(u32, u32)> = Vec::new();
        for &d in &self.sample_deltas {
            if let Some(last) = stts_entries.last_mut() {
                if last.1 == d {
                    last.0 += 1;
                    continue;
                }
            }
            stts_entries.push((1, d));
        }
        let mut stts = Vec::new();
        stts.extend_from_slice(&0u32.to_be_bytes());
        stts.extend_from_slice(&(stts_entries.len() as u32).to_be_bytes());
        for (cnt, delta) in stts_entries {
            stts.extend_from_slice(&cnt.to_be_bytes());
            stts.extend_from_slice(&delta.to_be_bytes());
        }
        append_box(&mut stbl, b"stts", &stts);

        if !self.sync_samples.is_empty() {
            let mut stss = Vec::new();
            stss.extend_from_slice(&0u32.to_be_bytes());
            stss.extend_from_slice(&(self.sync_samples.len() as u32).to_be_bytes());
            for &idx in &self.sync_samples {
                stss.extend_from_slice(&idx.to_be_bytes());
            }
            append_box(&mut stbl, b"stss", &stss);
        }

        let mut stsc = Vec::new();
        stsc.extend_from_slice(&0u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        append_box(&mut stbl, b"stsc", &stsc);

        let mut stsz = Vec::new();
        stsz.extend_from_slice(&0u32.to_be_bytes());
        stsz.extend_from_slice(&0u32.to_be_bytes());
        stsz.extend_from_slice(&(self.sample_sizes.len() as u32).to_be_bytes());
        for &sz in &self.sample_sizes {
            stsz.extend_from_slice(&sz.to_be_bytes());
        }
        append_box(&mut stbl, b"stsz", &stsz);

        let need_co64 = use_64bit_offsets
            || self
                .sample_offsets
                .iter()
                .any(|&off| off > u32::MAX as u64);
        if need_co64 {
            let mut co64 = Vec::with_capacity(8 + self.sample_offsets.len() * 8);
            co64.extend_from_slice(&0u32.to_be_bytes());
            co64.extend_from_slice(&(self.sample_offsets.len() as u32).to_be_bytes());
            for &off in &self.sample_offsets {
                co64.extend_from_slice(&off.to_be_bytes());
            }
            append_box(&mut stbl, b"co64", &co64);
        } else {
            let mut stco = Vec::with_capacity(8 + self.sample_offsets.len() * 4);
            stco.extend_from_slice(&0u32.to_be_bytes());
            stco.extend_from_slice(&(self.sample_offsets.len() as u32).to_be_bytes());
            for &off in &self.sample_offsets {
                stco.extend_from_slice(&(off as u32).to_be_bytes());
            }
            append_box(&mut stbl, b"stco", &stco);
        }

        append_box(&mut minf, b"stbl", &stbl);
        append_box(&mut mdia, b"minf", &minf);
        append_box(&mut trak, b"mdia", &mdia);
        append_box(&mut moov, b"trak", &trak);
        moov
    }

    fn write_visual_sample_entry_header(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&[0u8; 6]);
        dst.extend_from_slice(&1u16.to_be_bytes());
        dst.extend_from_slice(&[0u8; 16]);
        dst.extend_from_slice(&self.width.to_be_bytes());
        dst.extend_from_slice(&self.height.to_be_bytes());
        dst.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        dst.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        dst.extend_from_slice(&0u32.to_be_bytes());
        dst.extend_from_slice(&1u16.to_be_bytes());
        dst.extend_from_slice(&[0u8; 32]);
        dst.extend_from_slice(&0x0018u16.to_be_bytes());
        dst.extend_from_slice(&(-1i16).to_be_bytes());
    }

    fn build_avc1_box(&self) -> Vec<u8> {
        let mut avc1 = Vec::new();
        self.write_visual_sample_entry_header(&mut avc1);

        let sps = self.sps.as_deref().unwrap_or(&[]);
        let pps = self.pps.as_deref().unwrap_or(&[]);
        let mut avcc = Vec::new();
        avcc.push(1);
        avcc.push(sps.get(1).copied().unwrap_or(100));
        avcc.push(sps.get(2).copied().unwrap_or(0));
        avcc.push(sps.get(3).copied().unwrap_or(40));
        avcc.push(0xFF);
        if !sps.is_empty() {
            avcc.push(0xE1);
            avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(sps);
        } else {
            avcc.push(0xE0);
        }
        if !pps.is_empty() {
            avcc.push(1);
            avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
            avcc.extend_from_slice(pps);
        } else {
            avcc.push(0);
        }
        append_box(&mut avc1, b"avcC", &avcc);
        avc1
    }

    /// Builds an ISO/IEC 14496-15 §8.3.3.1.2 `hvc1` + `hvcC` (`HEVCDecoderConfigurationRecord`) box.
    fn build_hvc1_box(&self) -> Vec<u8> {
        let mut hvc1 = Vec::new();
        self.write_visual_sample_entry_header(&mut hvc1);

        let vps = self.vps.as_deref().unwrap_or(&[]);
        let sps = self.sps.as_deref().unwrap_or(&[]);
        let pps = self.pps.as_deref().unwrap_or(&[]);

        // Extract 12-byte profile_tier_level from HEVC SPS RBSP (starts at byte 1 of RBSP after 2-byte NAL header)
        let sps_rbsp = unescape_rbsp_prefix(sps.get(2..).unwrap_or(&[]), 24);
        let default_ptl: [u8; 12] = [
            0x01, // general_profile_space=0, tier=0, profile_idc=1 (Main)
            0x60, 0x00, 0x00, 0x00, // profile_compatibility_flags
            0x90, 0x00, 0x00, 0x00, 0x00, 0x00, // constraint_indicator_flags
            120,  // level_idc = 120 (Level 4.0)
        ];
        let max_sub_layers = sps_rbsp
            .first()
            .map(|b| ((b >> 1) & 0x07) + 1)
            .unwrap_or(1)
            .max(1);
        let temporal_nested = sps_rbsp.first().map(|b| b & 0x01).unwrap_or(1);
        let ptl_12: &[u8] = if sps_rbsp.len() >= 13 {
            &sps_rbsp[1..13]
        } else {
            &default_ptl
        };

        let mut hvcc = Vec::with_capacity(64 + vps.len() + sps.len() + pps.len());
        hvcc.push(1); // configurationVersion = 1
        hvcc.extend_from_slice(ptl_12); // 12 bytes profile_tier_level
        hvcc.extend_from_slice(&0xF000u16.to_be_bytes()); // min_spatial_segmentation_idc = 0
        hvcc.push(0xFC); // parallelismType = 0
        hvcc.push(0xFD); // chromaFormat = 1 (4:2:0)
        hvcc.push(0xF8); // bitDepthLumaMinus8 = 0 (8-bit)
        hvcc.push(0xF8); // bitDepthChromaMinus8 = 0 (8-bit)
        hvcc.extend_from_slice(&0u16.to_be_bytes()); // avgFrameRate = 0 (unspecified)
        // constantFrameRate(2)=0 | numTemporalLayers(3) | temporalIdNested(1) | lengthSizeMinusOne(2)=3
        hvcc.push(((max_sub_layers & 0x07) << 3) | ((temporal_nested & 0x01) << 2) | 0x03);

        let arrays: [(u8, &[u8]); 3] = [(32, vps), (33, sps), (34, pps)];
        let num_arrays = arrays.iter().filter(|(_, data)| !data.is_empty()).count() as u8;
        hvcc.push(num_arrays);
        for (nal_type, data) in arrays {
            if !data.is_empty() {
                hvcc.push(0x80 | nal_type); // array_completeness=1 | NAL_unit_type
                hvcc.extend_from_slice(&1u16.to_be_bytes()); // numNalus = 1
                hvcc.extend_from_slice(&(data.len() as u16).to_be_bytes());
                hvcc.extend_from_slice(data);
            }
        }

        append_box(&mut hvc1, b"hvcC", &hvcc);
        hvc1
    }
}

impl Drop for Mp4H264Recorder {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.finish();
        }
    }
}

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

fn write_identity_matrix(buf: &mut Vec<u8>) {
    let matrix: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
    for v in matrix {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn unescape_rbsp_prefix(ebsp: &[u8], max_out: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(ebsp.len().min(max_out));
    let mut i = 0;
    while i < ebsp.len() && out.len() < max_out {
        if i + 2 < ebsp.len() && ebsp[i] == 0 && ebsp[i + 1] == 0 && ebsp[i + 2] == 3 {
            out.push(0);
            if out.len() < max_out {
                out.push(0);
            }
            i += 3;
        } else {
            out.push(ebsp[i]);
            i += 1;
        }
    }
    out
}

fn append_box(parent: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    let size = (8 + payload.len()) as u32;
    parent.extend_from_slice(&size.to_be_bytes());
    parent.extend_from_slice(tag);
    parent.extend_from_slice(payload);
}

fn write_box<W: Write>(writer: &mut W, tag: &[u8; 4], payload: &[u8]) -> std::io::Result<()> {
    let size = (8 + payload.len()) as u32;
    writer.write_all(&size.to_be_bytes())?;
    writer.write_all(tag)?;
    writer.write_all(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mp4_hevc_hvc1_and_co64_boxes() {
        let tmp = std::env::temp_dir().join(format!(
            "rustcam_hevc_test_{}.mp4",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let mut rec =
            Mp4H264Recorder::start_at_path_for_codec(tmp.clone(), 1920, 1080, VideoCodec::H265)
                .expect("create hevc mp4");

        // Build synthetic Annex-B HEVC IDR frame (VPS=32, SPS=33, PPS=34, IDR_W_RADL=19)
        let mut au = Vec::new();
        au.extend_from_slice(&[0, 0, 0, 1, 0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF]);
        // SPS with 2-byte header (0x42, 0x01), 1-byte sps hdr (0x01), 12-byte PTL
        au.extend_from_slice(&[
            0, 0, 0, 1, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00,
            0x00, 0x00, 120,
        ]);
        au.extend_from_slice(&[0, 0, 0, 1, 0x44, 0x01, 0xC0, 0xF2]);
        au.extend_from_slice(&[0, 0, 0, 1, 0x26, 0x01, 0x80, 0xAA, 0xBB, 0xCC]);

        rec.write_annex_b_frame_ext(&au, 9000, None, None, None)
            .expect("write hevc idr");
        assert_eq!(rec.sample_count(), 1);

        // Verify 64-bit co64 generation when offsets > 4 GB
        let moov_64 = rec.build_moov_box(true);
        assert!(moov_64.windows(4).any(|w| w == b"hvc1"));
        assert!(moov_64.windows(4).any(|w| w == b"hvcC"));
        assert!(moov_64.windows(4).any(|w| w == b"co64"));

        let out_path = rec.finish().expect("finish hevc mp4");
        let bytes = fs::read(&out_path).expect("read finished mp4");
        assert!(bytes.windows(4).any(|w| w == b"hvc1"));
        assert!(bytes.windows(4).any(|w| w == b"hvcC"));
        assert!(bytes.windows(4).any(|w| w == b"stco"));
        let _ = fs::remove_file(&out_path);
    }
}
