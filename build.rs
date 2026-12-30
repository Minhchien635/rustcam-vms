use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "linux" {
        build_linux_decoder_shim();
        return;
    }
    if target_os != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));

    // 1. Generate multi-resolution 32-bit BGRA camera VMS icon (16x16, 32x32, 48x48)
    let ico_bytes = generate_ico(&[16, 32, 48]);
    let out_ico = out_dir.join("app.ico");
    fs::write(&out_ico, &ico_bytes).expect("Failed to write OUT_DIR/app.ico");

    let assets_dir = manifest_dir.join("assets");
    let _ = fs::create_dir_all(&assets_dir);
    let _ = fs::write(assets_dir.join("app.ico"), &ico_bytes);

    // 2. Generate Windows Application Manifest (Win7 SP1 - Win11, asInvoker).
    // Intentionally omits Common-Controls v6 so dark-theme checkboxes keep crisp light text.
    let manifest_path = out_dir.join("app.manifest");
    let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0" xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="x86" name="RustCam.VMS.Desktop" type="win32"/>
  <description>RustCam VMS</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <asmv3:application>
    <asmv3:windowsSettings xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">
      <dpiAware>true</dpiAware>
    </asmv3:windowsSettings>
  </asmv3:application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 7 -->
      <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
      <!-- Windows 8 -->
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <!-- Windows 8.1 -->
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <!-- Windows 10 / 11 -->
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;
    fs::write(&manifest_path, manifest_xml).expect("Failed to write app.manifest");

    // 3. Generate UTF-16LE (with BOM) Resource Script embedding Icon, Manifest, and VersionInfo
    let ico_rc = escape_rc_path(&out_ico);
    let manifest_rc = escape_rc_path(&manifest_path);
    let rc_content = format!(
        "1 ICON \"{ico_rc}\"\r\n\
         1 24 \"{manifest_rc}\"\r\n\
         \r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION 1,0,0,0\r\n\
         PRODUCTVERSION 1,0,0,0\r\n\
         FILEFLAGSMASK 0x3fL\r\n\
         FILEFLAGS 0x0L\r\n\
         FILEOS 0x00040004L\r\n\
         FILETYPE 0x1L\r\n\
         FILESUBTYPE 0x0L\r\n\
         BEGIN\r\n\
             BLOCK \"StringFileInfo\"\r\n\
             BEGIN\r\n\
                 BLOCK \"040904B0\"\r\n\
                 BEGIN\r\n\
                     VALUE \"CompanyName\", \"RustCam Security Systems\"\r\n\
                     VALUE \"FileDescription\", \"RustCam VMS — Phần mềm Xem & Quản Lí Camera Đa Hãng\"\r\n\
                     VALUE \"FileVersion\", \"1.0.0.0\"\r\n\
                     VALUE \"InternalName\", \"camera-app\"\r\n\
                     VALUE \"LegalCopyright\", \"Copyright © 2026 RustCam VMS. All rights reserved.\"\r\n\
                     VALUE \"OriginalFilename\", \"camera-app.exe\"\r\n\
                     VALUE \"ProductName\", \"RustCam VMS\"\r\n\
                     VALUE \"ProductVersion\", \"1.0.0\"\r\n\
                     VALUE \"Comments\", \"Hỗ trợ Hikvision ISAPI, Dahua/KBVision CGI, TVT NVMS-9000, ONVIF Profile S/G, RTSP H.264/H.265 (Windows 7 SP1 - Windows 11)\"\r\n\
                 END\r\n\
             END\r\n\
             BLOCK \"VarFileInfo\"\r\n\
             BEGIN\r\n\
                 VALUE \"Translation\", 0x0409, 1200\r\n\
             END\r\n\
         END\r\n"
    );
    let rc_path = out_dir.join("app.rc");
    write_utf16le_bom(&rc_path, &rc_content);

    // 4. Compile resource script with Windows SDK rc.exe
    let res_path = out_dir.join("app.res");
    let rc_exe = find_rc_exe().expect("Windows SDK rc.exe not found");
    let status = Command::new(&rc_exe)
        .args([
            "/nologo",
            "/fo",
            &res_path.to_string_lossy(),
            &rc_path.to_string_lossy(),
        ])
        .status()
        .expect("Failed to execute rc.exe");
    assert!(status.success(), "rc.exe failed with status: {status}");

    println!("cargo:rustc-link-arg-bins={}", res_path.display());
    println!("cargo:rustc-link-arg-bins=/LARGEADDRESSAWARE");
}

fn escape_rc_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

fn write_utf16le_bom(path: &Path, text: &str) {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFF);
    bytes.push(0xFE);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(path, bytes).expect("Failed to write UTF-16LE app.rc");
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(output) = Command::new("where.exe").arg("rc.exe").output() {
        if output.status.success() {
            let line = String::from_utf8_lossy(&output.stdout);
            if let Some(first) = line.lines().next() {
                let p = PathBuf::from(first.trim());
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if kits_bin.is_dir() {
        let mut versions: Vec<PathBuf> = fs::read_dir(kits_bin)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        versions.reverse();
        for v in &versions {
            let x64 = v.join("x64").join("rc.exe");
            if x64.exists() {
                return Some(x64);
            }
            let x86 = v.join("x86").join("rc.exe");
            if x86.exists() {
                return Some(x86);
            }
        }
    }
    None
}

fn generate_ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = sizes
        .iter()
        .map(|&s| (s, render_icon_dib(s)))
        .collect();

    let mut out = Vec::new();
    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (s, dib) in &images {
        let wh = if *s >= 256 { 0u8 } else { *s as u8 };
        out.push(wh); // width
        out.push(wh); // height
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bit count
        out.extend_from_slice(&(dib.len() as u32).to_le_bytes()); // bytes in res
        out.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in images {
        out.extend_from_slice(&dib);
    }
    out
}

fn render_icon_dib(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut pixels = vec![0u8; (size * size * 4) as usize]; // BGRA

    // Rounded navy badge with cyan border, camera lens ring, inner cyan lens, red REC dot
    let corner_r = s * 0.22;
    let border_w = (s * 0.06).max(1.0);
    let cx = s * 0.50;
    let cy = s * 0.52;
    let outer_r = s * 0.29;
    let mid_r = s * 0.21;
    let inner_r = s * 0.13;
    let rec_x = s * 0.77;
    let rec_y = s * 0.23;
    let rec_r = (s * 0.09).max(1.25);

    for py in 0..size {
        for px in 0..size {
            let x = px as f32 + 0.5;
            let y = py as f32 + 0.5;

            let d_badge = sd_rounded_box(x - s * 0.5, y - s * 0.5, s * 0.46, s * 0.46, corner_r);
            if d_badge > 0.6 {
                continue;
            }
            let badge_alpha = ((0.6 - d_badge) / 1.2).clamp(0.0, 1.0);

            // Base dark navy badge (#0D1B2A) with subtle vertical gradient
            let grad = (y / s).clamp(0.0, 1.0);
            let mut r = 13.0 + grad * 6.0;
            let mut g = 27.0 + grad * 12.0;
            let mut b = 42.0 + grad * 20.0;

            // Cyan outer border (#00B4D8)
            if d_badge > -border_w {
                let t = ((d_badge + border_w) / border_w).clamp(0.0, 1.0);
                r = lerp(r, 0.0, t * 0.9);
                g = lerp(g, 180.0, t * 0.9);
                b = lerp(b, 216.0, t * 0.9);
            }

            // Camera body rectangle behind lens
            let d_body = sd_rounded_box(x - cx, y - cy, s * 0.35, s * 0.23, s * 0.06);
            if d_body < 0.5 {
                let bt = ((0.5 - d_body) / 1.0).clamp(0.0, 1.0) * 0.28;
                r = lerp(r, 144.0, bt);
                g = lerp(g, 224.0, bt);
                b = lerp(b, 239.0, bt);
            }

            // Lens distance
            let dx = x - cx;
            let dy = y - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            // Outer lens ring (#E0F7FA)
            if dist <= outer_r + 0.6 && dist >= mid_r - 0.5 {
                let outer_a = ((outer_r + 0.6 - dist) / 1.1).clamp(0.0, 1.0);
                let inner_a = ((dist - (mid_r - 0.5)) / 1.0).clamp(0.0, 1.0);
                let a = outer_a.min(inner_a);
                r = lerp(r, 224.0, a);
                g = lerp(g, 247.0, a);
                b = lerp(b, 250.0, a);
            }

            // Dark iris ring
            if dist < mid_r && dist >= inner_r {
                let a = ((mid_r - dist) / 1.0).clamp(0.0, 1.0);
                r = lerp(r, 10.0, a);
                g = lerp(g, 20.0, a);
                b = lerp(b, 34.0, a);
            }

            // Glowing inner cyan lens (#00B4D8 -> #90E0EF)
            if dist <= inner_r + 0.5 {
                let a = ((inner_r + 0.5 - dist) / 1.0).clamp(0.0, 1.0);
                let gl = (1.0 - (dist / inner_r)).clamp(0.0, 1.0);
                r = lerp(r, lerp(0.0, 144.0, gl), a);
                g = lerp(g, lerp(180.0, 224.0, gl), a);
                b = lerp(b, lerp(216.0, 245.0, gl), a);
            }

            // Specular highlight dot on lens
            let hx = x - (cx - s * 0.05);
            let hy = y - (cy - s * 0.05);
            let hdist = (hx * hx + hy * hy).sqrt();
            let hr = (s * 0.05).max(0.8);
            if hdist <= hr {
                let a = (1.0 - hdist / hr).clamp(0.0, 1.0) * 0.9;
                r = lerp(r, 255.0, a);
                g = lerp(g, 255.0, a);
                b = lerp(b, 255.0, a);
            }

            // Red REC dot (#EF233C) top-right
            let rx = x - rec_x;
            let ry = y - rec_y;
            let rdist = (rx * rx + ry * ry).sqrt();
            if rdist <= rec_r + 0.5 {
                let a = ((rec_r + 0.5 - rdist) / 1.0).clamp(0.0, 1.0);
                r = lerp(r, 239.0, a);
                g = lerp(g, 35.0, a);
                b = lerp(b, 60.0, a);
            }

            // BMP DIB is bottom-up
            let row = (size - 1 - py) as usize;
            let idx = (row * size as usize + px as usize) * 4;
            pixels[idx] = b.clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = (badge_alpha * 255.0).clamp(0.0, 255.0) as u8;
        }
    }

    let and_row_bytes = (((size + 31) / 32) * 4) as usize;
    let and_mask = vec![0u8; and_row_bytes * size as usize];

    let mut dib = Vec::with_capacity(40 + pixels.len() + and_mask.len());
    // BITMAPINFOHEADER (40 bytes)
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(size as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&((pixels.len() + and_mask.len()) as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    dib.extend_from_slice(&pixels);
    dib.extend_from_slice(&and_mask);
    dib
}

fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn build_linux_decoder_shim() {
    println!("cargo:rerun-if-changed=src/linux_decoder_shim.c");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR missing"));
    let src_c = manifest_dir.join("src").join("linux_decoder_shim.c");
    let obj_path = out_dir.join("linux_decoder_shim.o");
    let lib_path = out_dir.join("librustcam_ffshim.a");

    let cflags_out = Command::new("pkg-config")
        .args(["--cflags", "libavcodec", "libavutil"])
        .output()
        .expect("Failed to run pkg-config for libavcodec/libavutil");
    if !cflags_out.status.success() {
        panic!(
            "pkg-config --cflags libavcodec libavutil failed: {}",
            String::from_utf8_lossy(&cflags_out.stderr)
        );
    }
    let cflags_str = String::from_utf8_lossy(&cflags_out.stdout);

    let mut gcc = Command::new("gcc");
    gcc.args(["-O3", "-fPIC", "-Wall", "-c"]);
    for flag in cflags_str.split_whitespace() {
        gcc.arg(flag);
    }
    gcc.arg(&src_c).arg("-o").arg(&obj_path);
    let st = gcc.status().expect("Failed to execute gcc");
    if !st.success() {
        panic!("gcc failed compiling src/linux_decoder_shim.c");
    }

    let ar_st = Command::new("ar")
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .expect("Failed to execute ar");
    if !ar_st.success() {
        panic!("ar failed archiving librustcam_ffshim.a");
    }

    let libs_out = Command::new("pkg-config")
        .args(["--libs", "libavcodec", "libavutil"])
        .output()
        .expect("Failed to run pkg-config --libs libavcodec libavutil");
    if !libs_out.status.success() {
        panic!(
            "pkg-config --libs libavcodec libavutil failed: {}",
            String::from_utf8_lossy(&libs_out.stderr)
        );
    }
    let libs_str = String::from_utf8_lossy(&libs_out.stdout);
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=rustcam_ffshim");
    for tok in libs_str.split_whitespace() {
        if let Some(dir) = tok.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
        } else if let Some(lib) = tok.strip_prefix("-l") {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
