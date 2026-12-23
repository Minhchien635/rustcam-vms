use crate::config::sanitize_filename;
use crate::decoder::DecodedFrame;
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

    Ok(DecodedFrame {
        width: info.width,
        height: info.height,
        bgra,
    })
}

/// Minimal, dependency-free ISO-BMFF (.mp4) single-track H.264 recorder.
/// Stores AVCC length-prefixed samples in `mdat` and writes `moov` cleanly on `finish()`,
/// producing clips playable in Windows Media Player, Movies & TV, and VLC.
pub struct Mp4H264Recorder {
    file: File,
    pub path: PathBuf,
    mdat_size_offset: u64,
    width: u16,
    height: u16,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    sample_sizes: Vec<u32>,
    sample_offsets: Vec<u32>,
    sample_deltas: Vec<u32>,
    sync_samples: Vec<u32>,
    last_rtp_ts: Option<u32>,
    started_with_idr: bool,
    current_offset: u64,
    finished: bool,
}

impl Mp4H264Recorder {
    pub fn start(cam_name: &str, dir: &str, width: u32, height: u32) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("Không tạo được thư mục {dir}: {e}"))?;
        let ts = Local::now().format("%Y%m%d_%H%M%S");
        let safe_name = sanitize_filename(cam_name);
        let path = Path::new(dir).join(format!("{safe_name}_{ts}.mp4"));
        Self::start_at_path(path, width, height)
    }

    pub fn start_at_path(path: PathBuf, width: u32, height: u32) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Không tạo được thư mục ghi hình: {e}"))?;
            }
        }
        let mut file = File::create(&path)
            .map_err(|e| format!("Không tạo được file ghi hình {}: {e}", path.display()))?;

        // Write ftyp box
        let mut ftyp = Vec::with_capacity(32);
        ftyp.extend_from_slice(b"isom");
        ftyp.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        ftyp.extend_from_slice(b"isomiso2avc1mp41");
        write_box(&mut file, b"ftyp", &ftyp).map_err(|e| format!("Lỗi ghi ftyp box: {e}"))?;

        let mdat_size_offset = file
            .stream_position()
            .map_err(|e| format!("Lỗi lấy vị trí file: {e}"))?;
        file.write_all(&0u32.to_be_bytes())
            .and_then(|_| file.write_all(b"mdat"))
            .map_err(|e| format!("Lỗi ghi mdat header: {e}"))?;
        let mdat_data_start = mdat_size_offset + 8;

        Ok(Self {
            file,
            path,
            mdat_size_offset,
            width: width.max(352) as u16,
            height: height.max(240) as u16,
            sps: None,
            pps: None,
            sample_sizes: Vec::new(),
            sample_offsets: Vec::new(),
            sample_deltas: Vec::new(),
            sync_samples: Vec::new(),
            last_rtp_ts: None,
            started_with_idr: false,
            current_offset: mdat_data_start,
            finished: false,
        })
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
        if self.finished {
            return Ok(());
        }
        let nals = split_annex_b_nals(annex_b);
        if nals.is_empty() {
            return Ok(());
        }

        let mut is_idr = false;
        let mut avcc_sample = Vec::with_capacity(annex_b.len() + 16);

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
                avcc_sample.extend_from_slice(&len.to_be_bytes());
                avcc_sample.extend_from_slice(nal);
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

        if avcc_sample.is_empty() {
            return Ok(());
        }

        if !self.started_with_idr {
            if is_idr && self.sps.is_some() && self.pps.is_some() {
                self.started_with_idr = true;
            } else {
                return Ok(());
            }
        }

        if self.current_offset + avcc_sample.len() as u64 > u32::MAX as u64 {
            return Ok(());
        }

        self.file
            .write_all(&avcc_sample)
            .map_err(|e| format!("Lỗi ghi frame vào MP4: {e}"))?;

        let sample_index_1based = (self.sample_sizes.len() + 1) as u32;
        self.sample_offsets.push(self.current_offset as u32);
        self.sample_sizes.push(avcc_sample.len() as u32);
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
        self.current_offset += avcc_sample.len() as u64;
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

        let mdat_end = self.current_offset;
        let mdat_size = (mdat_end - self.mdat_size_offset) as u32;
        self.file
            .seek(SeekFrom::Start(self.mdat_size_offset))
            .map_err(|e| format!("Lỗi seek mdat: {e}"))?;
        self.file
            .write_all(&mdat_size.to_be_bytes())
            .map_err(|e| format!("Lỗi cập nhật mdat size: {e}"))?;

        self.file
            .seek(SeekFrom::Start(mdat_end))
            .map_err(|e| format!("Lỗi seek cuối file MP4: {e}"))?;

        if !self.sample_sizes.is_empty() {
            while self.sample_deltas.len() < self.sample_sizes.len() {
                let last = self.sample_deltas.last().copied().unwrap_or(3600);
                self.sample_deltas.push(last);
            }
            let moov = self.build_moov_box();
            write_box(&mut self.file, b"moov", &moov)
                .map_err(|e| format!("Lỗi ghi moov box: {e}"))?;
        }

        self.file
            .flush()
            .map_err(|e| format!("Lỗi flush file MP4: {e}"))?;

        Ok(self.path.clone())
    }

    fn build_moov_box(&self) -> Vec<u8> {
        let timescale: u32 = 90_000;
        let total_duration: u32 = self.sample_deltas.iter().copied().sum();

        let mut moov = Vec::new();
        let mut mvhd = Vec::new();
        mvhd.extend_from_slice(&0u32.to_be_bytes());
        mvhd.extend_from_slice(&0u32.to_be_bytes());
        mvhd.extend_from_slice(&0u32.to_be_bytes());
        mvhd.extend_from_slice(&timescale.to_be_bytes());
        mvhd.extend_from_slice(&total_duration.to_be_bytes());
        mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd.extend_from_slice(&0x0100u16.to_be_bytes());
        mvhd.extend_from_slice(&[0u8; 10]);
        write_identity_matrix(&mut mvhd);
        mvhd.extend_from_slice(&[0u8; 24]);
        mvhd.extend_from_slice(&2u32.to_be_bytes());
        append_box(&mut moov, b"mvhd", &mvhd);

        let mut trak = Vec::new();
        let mut tkhd = Vec::new();
        tkhd.extend_from_slice(&0x0000_0003u32.to_be_bytes());
        tkhd.extend_from_slice(&0u32.to_be_bytes());
        tkhd.extend_from_slice(&0u32.to_be_bytes());
        tkhd.extend_from_slice(&1u32.to_be_bytes());
        tkhd.extend_from_slice(&0u32.to_be_bytes());
        tkhd.extend_from_slice(&total_duration.to_be_bytes());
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
        mdhd.extend_from_slice(&0u32.to_be_bytes());
        mdhd.extend_from_slice(&0u32.to_be_bytes());
        mdhd.extend_from_slice(&0u32.to_be_bytes());
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&total_duration.to_be_bytes());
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
        let avc1 = self.build_avc1_box();
        let mut stsd = Vec::new();
        stsd.extend_from_slice(&0u32.to_be_bytes());
        stsd.extend_from_slice(&1u32.to_be_bytes());
        append_box(&mut stsd, b"avc1", &avc1);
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

        let mut stco = Vec::new();
        stco.extend_from_slice(&0u32.to_be_bytes());
        stco.extend_from_slice(&(self.sample_offsets.len() as u32).to_be_bytes());
        for &off in &self.sample_offsets {
            stco.extend_from_slice(&off.to_be_bytes());
        }
        append_box(&mut stbl, b"stco", &stco);

        append_box(&mut minf, b"stbl", &stbl);
        append_box(&mut mdia, b"minf", &minf);
        append_box(&mut trak, b"mdia", &mdia);
        append_box(&mut moov, b"trak", &trak);
        moov
    }

    fn build_avc1_box(&self) -> Vec<u8> {
        let mut avc1 = Vec::new();
        avc1.extend_from_slice(&[0u8; 6]);
        avc1.extend_from_slice(&1u16.to_be_bytes());
        avc1.extend_from_slice(&[0u8; 16]);
        avc1.extend_from_slice(&self.width.to_be_bytes());
        avc1.extend_from_slice(&self.height.to_be_bytes());
        avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        avc1.extend_from_slice(&0x0048_0000u32.to_be_bytes());
        avc1.extend_from_slice(&0u32.to_be_bytes());
        avc1.extend_from_slice(&1u16.to_be_bytes());
        avc1.extend_from_slice(&[0u8; 32]);
        avc1.extend_from_slice(&0x0018u16.to_be_bytes());
        avc1.extend_from_slice(&(-1i16).to_be_bytes());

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

fn append_box(parent: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
    let size = (8 + payload.len()) as u32;
    parent.extend_from_slice(&size.to_be_bytes());
    parent.extend_from_slice(tag);
    parent.extend_from_slice(payload);
}

fn write_box(file: &mut File, tag: &[u8; 4], payload: &[u8]) -> std::io::Result<()> {
    let size = (8 + payload.len()) as u32;
    file.write_all(&size.to_be_bytes())?;
    file.write_all(tag)?;
    file.write_all(payload)
}
