#!/usr/bin/env bash
set -euo pipefail

APP_NAME="rustcam-vms"
PKG_VER="1.0.0"
PKG_REV="1"
ARCH="amd64"
SRC_DIR="$(pwd)"
WORK_DIR="/tmp/${APP_NAME}-build"
STAGE_DIR="/tmp/${APP_NAME}_${PKG_VER}-${PKG_REV}_${ARCH}"
OUT_DEB="${SRC_DIR}/${APP_NAME}_${PKG_VER}-${PKG_REV}_${ARCH}.deb"

export PATH="$HOME/.cargo/bin:$PATH"

echo "=== 1. Syncing source into WSL build dir ($WORK_DIR) ==="
rm -rf "$WORK_DIR" "$STAGE_DIR"
mkdir -p "$WORK_DIR"
cp "$SRC_DIR/Cargo.toml" "$WORK_DIR/"
cp "$SRC_DIR/Cargo.lock" "$WORK_DIR/"
cp "$SRC_DIR/build.rs" "$WORK_DIR/"
cp -r "$SRC_DIR/src" "$WORK_DIR/src"
cp -r "$SRC_DIR/tests" "$WORK_DIR/tests"
if [ -f "$SRC_DIR/README.md" ]; then
    cp "$SRC_DIR/README.md" "$WORK_DIR/"
fi

cd "$WORK_DIR"

echo "=== 2. Running unit & offline tests on Linux ==="
cargo test --lib
cargo test --test live_camera_verify

echo "=== 3. Building release binary (x86_64-unknown-linux-gnu) ==="
cargo build --release

BIN_PATH="$WORK_DIR/target/release/camera-app"
test -x "$BIN_PATH"

echo "=== 4. Staging Debian package layout ==="
mkdir -p "$STAGE_DIR/DEBIAN"
mkdir -p "$STAGE_DIR/usr/bin"
mkdir -p "$STAGE_DIR/usr/share/applications"
mkdir -p "$STAGE_DIR/usr/share/icons/hicolor/64x64/apps"
mkdir -p "$STAGE_DIR/usr/share/doc/${APP_NAME}"

install -m 0755 "$BIN_PATH" "$STAGE_DIR/usr/bin/${APP_NAME}"
strip --strip-unneeded "$STAGE_DIR/usr/bin/${APP_NAME}" 2>/dev/null || true

# Generate crisp 64x64 PNG icon via Python stdlib (no extra packages required)
python3 - "$STAGE_DIR/usr/share/icons/hicolor/64x64/apps/${APP_NAME}.png" <<'PYEOF'
import math, struct, sys, zlib

size = 64
pixels = bytearray()
for py in range(size):
    for px in range(size):
        u = (px + 0.5) / size * 2.0 - 1.0
        v = (py + 0.5) / size * 2.0 - 1.0
        qx = abs(u) - 0.54
        qy = abs(v) - 0.54
        d = math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - 0.34
        alpha = max(0.0, min(1.0, 0.5 - d * size * 0.5))
        t = (px + py) / (2.0 * size)
        r = 15.0 + (22.0 - 15.0) * t
        g = 23.0 + (48.0 - 23.0) * t
        b = 42.0 + (78.0 - 42.0) * t
        # Lens ring
        dist = math.hypot(u, v)
        if 0.36 <= dist <= 0.46:
            r, g, b = 56.0, 189.0, 248.0
        elif dist < 0.24:
            r, g, b = 10.0, 16.0, 30.0
            if math.hypot(u + 0.08, v + 0.08) < 0.06:
                r, g, b = 186.0, 230.0, 253.0
        # Live indicator dot
        if math.hypot(u - 0.48, v + 0.48) < 0.11:
            r, g, b = 52.0, 211.0, 153.0
        pixels.extend([
            int(max(0, min(255, r))),
            int(max(0, min(255, g))),
            int(max(0, min(255, b))),
            int(max(0, min(255, alpha * 255.0))),
        ])

def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)

raw = b"".join(b"\x00" + bytes(pixels[y*size*4:(y+1)*size*4]) for y in range(size))
ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
with open(sys.argv[1], "wb") as f:
    f.write(png)
PYEOF

cat > "$STAGE_DIR/usr/share/applications/${APP_NAME}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=RustCam VMS
GenericName=Camera Viewer & NVR Manager
Comment=Xem & Quan Li Camera Da Hang (Hikvision, Dahua, TVT, ONVIF, RTSP)
Exec=/usr/bin/${APP_NAME}
Icon=${APP_NAME}
Terminal=false
Categories=AudioVideo;Video;Network;
StartupNotify=true
EOF

if [ -f "$WORK_DIR/README.md" ]; then
    install -m 0644 "$WORK_DIR/README.md" "$STAGE_DIR/usr/share/doc/${APP_NAME}/README.md"
fi

# Calculate exact ELF runtime dependencies via dpkg-shlibdeps
mkdir -p "$WORK_DIR/debian"
touch "$WORK_DIR/debian/control"
SHLIB_DEPS="$(cd "$WORK_DIR" && dpkg-shlibdeps -O "$STAGE_DIR/usr/bin/${APP_NAME}" | sed 's/^shlibs:Depends=//')"
echo "Detected shlibs:Depends = $SHLIB_DEPS"

INSTALLED_KB="$(du -sk "$STAGE_DIR/usr" | awk '{print $1}')"

cat > "$STAGE_DIR/DEBIAN/control" <<EOF
Package: ${APP_NAME}
Version: ${PKG_VER}-${PKG_REV}
Section: video
Priority: optional
Architecture: ${ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: RustCam VMS <noreply@example.com>
Depends: ${SHLIB_DEPS}, fonts-dejavu-core
Recommends: xdg-utils, libgl1-mesa-dri
Description: RustCam VMS - Camera Viewer and NVR Manager
 Lightweight native Rust camera viewer and NVR/DVR management desktop app
 supporting Hikvision ISAPI, Dahua/KBVision CGI, TVT NVMS-9000, ONVIF
 Profile S/G, and standalone RTSP H.264/H.265 streams via FFmpeg libavcodec.
EOF

echo "=== 5. Building .deb package ==="
dpkg-deb --build --root-owner-group "$STAGE_DIR" "$OUT_DEB"
rm -rf "$WORK_DIR" "$STAGE_DIR"

ls -lh "$OUT_DEB"
echo "=== 6. Package metadata & contents ==="
dpkg-deb --info "$OUT_DEB"
dpkg-deb --contents "$OUT_DEB"
