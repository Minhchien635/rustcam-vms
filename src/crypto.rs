use base64::Engine;
use std::collections::hash_map::RandomState;
#[cfg(windows)]
use std::ffi::c_void;
use std::hash::{BuildHasher, Hasher};
#[cfg(windows)]
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
#[cfg(windows)]
use windows::core::{PCSTR, PCWSTR};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub const PORTABLE_ENC_PREFIX: &str = "enc1:";
pub const DPAPI_PREFIX: &str = "dpapi:";
#[cfg(windows)]
const ENTROPY: &[u8] = b"RustCamVMS-DPAPI-v1";
#[cfg(windows)]
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;

// Application master key for portable cross-PC config encryption (enc1:).
// Allows cameras_config.json to be copied cleanly between Windows 7/10/11 PCs
// without exposing plaintext passwords or breaking on Windows DPAPI machine keys.
const PORTABLE_MASTER_KEY: [u8; 32] = [
    0x6A, 0x91, 0x3C, 0xD4, 0x52, 0xE7, 0x8B, 0x19,
    0x4F, 0xA2, 0x76, 0x0E, 0xC5, 0x38, 0x9D, 0xB1,
    0x27, 0xF0, 0x64, 0x83, 0xDE, 0x55, 0x1C, 0xAB,
    0x72, 0x09, 0xE4, 0x3B, 0x98, 0x41, 0xCA, 0x6F,
];

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
#[repr(C)]
struct DataBlob {
    cb_data: u32,
    pb_data: *mut u8,
}

#[cfg(windows)]
type FnCryptProtectData = unsafe extern "system" fn(
    p_data_in: *const DataBlob,
    sz_data_descr: *const u16,
    p_optional_entropy: *const DataBlob,
    pv_reserved: *mut c_void,
    p_prompt_struct: *mut c_void,
    dw_flags: u32,
    p_data_out: *mut DataBlob,
) -> i32;

#[cfg(windows)]
type FnCryptUnprotectData = unsafe extern "system" fn(
    p_data_in: *const DataBlob,
    ppsz_data_descr: *mut *mut u16,
    p_optional_entropy: *const DataBlob,
    pv_reserved: *mut c_void,
    p_prompt_struct: *mut c_void,
    dw_flags: u32,
    p_data_out: *mut DataBlob,
) -> i32;

#[cfg(windows)]
extern "system" {
    fn LocalFree(hmem: *mut c_void) -> *mut c_void;
}

#[cfg(windows)]
struct DpapiApi {
    protect: FnCryptProtectData,
    unprotect: FnCryptUnprotectData,
}

#[cfg(windows)]
static DPAPI_API: OnceLock<Result<DpapiApi, String>> = OnceLock::new();

#[cfg(windows)]
fn load_dpapi() -> Result<&'static DpapiApi, String> {
    let res = DPAPI_API.get_or_init(|| unsafe {
        let dll_name: Vec<u16> = "crypt32.dll\0".encode_utf16().collect();
        let hmod = LoadLibraryW(PCWSTR(dll_name.as_ptr()))
            .map_err(|_| "Không tải được thư viện mã hóa crypt32.dll.".to_string())?;

        let p_protect = GetProcAddress(hmod, PCSTR(b"CryptProtectData\0".as_ptr()))
            .ok_or_else(|| "Không tìm thấy hàm CryptProtectData.".to_string())?;
        let p_unprotect = GetProcAddress(hmod, PCSTR(b"CryptUnprotectData\0".as_ptr()))
            .ok_or_else(|| "Không tìm thấy hàm CryptUnprotectData.".to_string())?;

        Ok(DpapiApi {
            protect: std::mem::transmute(p_protect),
            unprotect: std::mem::transmute(p_unprotect),
        })
    });
    res.as_ref().map_err(Clone::clone)
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256
// ---------------------------------------------------------------------------
const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust RFC 2104 HMAC-SHA256
// ---------------------------------------------------------------------------
fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let kh = sha256(key);
        k_block[..32].copy_from_slice(&kh);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + data.len());
    for &b in &k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    for &b in &k_block {
        outer.push(b ^ 0x5c);
    }
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

// ---------------------------------------------------------------------------
// Pure-Rust RFC 8439 ChaCha20
// ---------------------------------------------------------------------------
#[inline]
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);

    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut state = [0u32; 16];
    state[0] = 0x61707865;
    state[1] = 0x3320646e;
    state[2] = 0x79622d32;
    state[3] = 0x6b206574;
    for i in 0..8 {
        state[4 + i] = u32::from_le_bytes([
            key[i * 4],
            key[i * 4 + 1],
            key[i * 4 + 2],
            key[i * 4 + 3],
        ]);
    }
    state[12] = counter;
    for i in 0..3 {
        state[13 + i] = u32::from_le_bytes([
            nonce[i * 4],
            nonce[i * 4 + 1],
            nonce[i * 4 + 2],
            nonce[i * 4 + 3],
        ]);
    }

    let mut working = state;
    for _ in 0..10 {
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(state[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn chacha20_xor(key: &[u8; 32], nonce: &[u8; 12], initial_counter: u32, input: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; input.len()];
    let mut counter = initial_counter;
    for (chunk_idx, chunk) in input.chunks(64).enumerate() {
        let ks = chacha20_block(key, counter, nonce);
        counter = counter.wrapping_add(1);
        let base = chunk_idx * 64;
        for (i, &b) in chunk.iter().enumerate() {
            out[base + i] = b ^ ks[i];
        }
    }
    out
}

fn generate_nonce_12() -> [u8; 12] {
    let mut seed = Vec::with_capacity(48);
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(0x9E37_79B9_7F4A_7C15);
    seed.extend_from_slice(&h1.finish().to_le_bytes());

    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(0xBF58_476D_1CE4_E5B9);
    seed.extend_from_slice(&h2.finish().to_le_bytes());

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    seed.extend_from_slice(&nanos.to_le_bytes());
    seed.extend_from_slice(&std::process::id().to_le_bytes());
    seed.extend_from_slice(&NONCE_COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());

    let digest = sha256(&seed);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&digest[..12]);
    nonce
}

fn encrypt_portable(plaintext: &str) -> String {
    let nonce = generate_nonce_12();
    let mut key_msg = Vec::with_capacity(32);
    key_msg.extend_from_slice(b"RustCamVMS-enc1-key");
    key_msg.extend_from_slice(&nonce);
    let enc_key = hmac_sha256(&PORTABLE_MASTER_KEY, &key_msg);

    let ciphertext = chacha20_xor(&enc_key, &nonce, 1, plaintext.as_bytes());

    let mut mac_msg = Vec::with_capacity(32 + ciphertext.len());
    mac_msg.extend_from_slice(b"RustCamVMS-enc1-mac");
    mac_msg.extend_from_slice(&nonce);
    mac_msg.extend_from_slice(&ciphertext);
    let tag_full = hmac_sha256(&PORTABLE_MASTER_KEY, &mac_msg);

    let mut payload = Vec::with_capacity(12 + ciphertext.len() + 16);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&ciphertext);
    payload.extend_from_slice(&tag_full[..16]);

    let b64 = base64::engine::general_purpose::STANDARD.encode(&payload);
    format!("{PORTABLE_ENC_PREFIX}{b64}")
}

fn decrypt_portable(b64: &str) -> Result<String, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Dữ liệu mật khẩu mã hóa không hợp lệ: {e}"))?;
    if raw.len() < 28 {
        return Err("Dữ liệu mật khẩu mã hóa bị thiếu.".to_string());
    }
    let nonce_slice = &raw[..12];
    let ciphertext = &raw[12..raw.len() - 16];
    let tag = &raw[raw.len() - 16..];

    let mut mac_msg = Vec::with_capacity(32 + ciphertext.len());
    mac_msg.extend_from_slice(b"RustCamVMS-enc1-mac");
    mac_msg.extend_from_slice(nonce_slice);
    mac_msg.extend_from_slice(ciphertext);
    let expected = hmac_sha256(&PORTABLE_MASTER_KEY, &mac_msg);

    let mut diff = 0u8;
    for i in 0..16 {
        diff |= tag[i] ^ expected[i];
    }
    if diff != 0 {
        return Err("Mật khẩu mã hóa không hợp lệ hoặc bị hỏng.".to_string());
    }

    let mut key_msg = Vec::with_capacity(32);
    key_msg.extend_from_slice(b"RustCamVMS-enc1-key");
    key_msg.extend_from_slice(nonce_slice);
    let enc_key = hmac_sha256(&PORTABLE_MASTER_KEY, &key_msg);

    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(nonce_slice);
    let plain_bytes = chacha20_xor(&enc_key, &nonce, 1, ciphertext);
    String::from_utf8(plain_bytes)
        .map_err(|e| format!("Mật khẩu giải mã không phải UTF-8: {e}"))
}

#[cfg(windows)]
pub fn encrypt_dpapi(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    if plaintext.starts_with(DPAPI_PREFIX) {
        return Ok(plaintext.to_string());
    }

    let api = load_dpapi()?;
    let in_bytes = plaintext.as_bytes();
    let in_blob = DataBlob {
        cb_data: in_bytes.len() as u32,
        pb_data: in_bytes.as_ptr() as *mut u8,
    };
    let entropy_blob = DataBlob {
        cb_data: ENTROPY.len() as u32,
        pb_data: ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    let ok = unsafe {
        (api.protect)(
            &in_blob,
            ptr::null(),
            &entropy_blob,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return Err("Mã hóa mật khẩu DPAPI thất bại.".to_string());
    }

    let encrypted = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let b64 = base64::engine::general_purpose::STANDARD.encode(slice);
        LocalFree(out_blob.pb_data as *mut c_void);
        b64
    };
    Ok(format!("{DPAPI_PREFIX}{encrypted}"))
}

#[cfg(not(windows))]
pub fn encrypt_dpapi(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    Err("DPAPI chỉ hỗ trợ trên Windows; trên Linux hãy dùng mã hóa di động enc1:.".to_string())
}

#[cfg(windows)]
fn decrypt_dpapi(b64: &str) -> Result<String, String> {
    let cipher = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Dữ liệu mật khẩu mã hóa không hợp lệ: {e}"))?;

    let api = load_dpapi()?;
    let in_blob = DataBlob {
        cb_data: cipher.len() as u32,
        pb_data: cipher.as_ptr() as *mut u8,
    };
    let entropy_blob = DataBlob {
        cb_data: ENTROPY.len() as u32,
        pb_data: ENTROPY.as_ptr() as *mut u8,
    };
    let mut out_blob = DataBlob {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    let ok = unsafe {
        (api.unprotect)(
            &in_blob,
            ptr::null_mut(),
            &entropy_blob,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pb_data.is_null() {
        return Err(
            "Không giải mã được mật khẩu (có thể file được copy từ tài khoản Windows khác)."
                .to_string(),
        );
    }

    let plain = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
        let text = String::from_utf8(slice.to_vec())
            .map_err(|e| format!("Mật khẩu giải mã không phải UTF-8: {e}"));
        LocalFree(out_blob.pb_data as *mut c_void);
        text
    }?;
    Ok(plain)
}

#[cfg(not(windows))]
fn decrypt_dpapi(_b64: &str) -> Result<String, String> {
    Err(
        "Mật khẩu định dạng dpapi: chỉ giải mã được trên máy Windows gốc; hãy mở app trên Windows để tự nâng cấp sang enc1:."
            .to_string(),
    )
}

pub fn is_encrypted(s: &str) -> bool {
    s.starts_with(PORTABLE_ENC_PREFIX) || s.starts_with(DPAPI_PREFIX)
}

pub fn encrypt_password(plaintext: &str) -> Result<String, String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    if plaintext.starts_with(PORTABLE_ENC_PREFIX) {
        return Ok(plaintext.to_string());
    }
    if let Some(dpapi_b64) = plaintext.strip_prefix(DPAPI_PREFIX) {
        let plain = decrypt_dpapi(dpapi_b64.trim())?;
        return Ok(encrypt_portable(&plain));
    }
    Ok(encrypt_portable(plaintext))
}

pub fn decrypt_password(stored: &str) -> Result<String, String> {
    if stored.is_empty() {
        return Ok(String::new());
    }
    if let Some(b64) = stored.strip_prefix(PORTABLE_ENC_PREFIX) {
        return decrypt_portable(b64.trim());
    }
    if let Some(b64) = stored.strip_prefix(DPAPI_PREFIX) {
        return decrypt_dpapi(b64.trim());
    }
    // Legacy plaintext stored before encryption migration
    Ok(stored.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn test_sha256_and_chacha20_vectors() {
        assert_eq!(
            to_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // RFC 8439 Section 2.4.2 test vector
        let key: [u8; 32] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
            0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
            0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17,
            0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f,
        ];
        let nonce: [u8; 12] = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x4a, 0x00, 0x00, 0x00, 0x00,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let ct = chacha20_xor(&key, &nonce, 1, pt);
        assert_eq!(
            to_hex(&ct[..16]),
            "6e2e359a2568f98041ba0728dd0d6981"
        );
        assert_eq!(chacha20_xor(&key, &nonce, 1, &ct), pt);
    }

    #[test]
    fn test_portable_encrypt_decrypt_roundtrip_and_tamper() {
        for pw in ["SamplePass#1", "SamplePass#2", "P@ssw0rd! Tiếng Việt"] {
            let enc1 = encrypt_password(pw).expect("encrypt1 failed");
            let enc2 = encrypt_password(pw).expect("encrypt2 failed");
            assert!(enc1.starts_with(PORTABLE_ENC_PREFIX), "missing enc1 prefix: {enc1}");
            assert!(is_encrypted(&enc1));
            assert_ne!(enc1, enc2, "nonces must produce distinct ciphertexts");
            assert!(!enc1.contains(pw), "ciphertext must not contain plaintext");
            let dec = decrypt_password(&enc1).expect("decrypt failed");
            assert_eq!(dec, pw);
        }

        // Flip a byte in the ciphertext/tag and verify authentication rejects it
        let enc = encrypt_password("TamperTest#99").unwrap();
        let mut raw = base64::engine::general_purpose::STANDARD
            .decode(&enc[PORTABLE_ENC_PREFIX.len()..])
            .unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        let tampered = format!(
            "{PORTABLE_ENC_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(&raw)
        );
        assert!(decrypt_password(&tampered).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn test_dpapi_backward_compat_roundtrip() {
        let legacy_dpapi = encrypt_dpapi("LegacyDpapi#123").expect("dpapi encrypt failed");
        assert!(legacy_dpapi.starts_with(DPAPI_PREFIX));
        assert!(is_encrypted(&legacy_dpapi));
        assert_eq!(decrypt_password(&legacy_dpapi).unwrap(), "LegacyDpapi#123");

        let upgraded = encrypt_password(&legacy_dpapi).expect("upgrade failed");
        assert!(upgraded.starts_with(PORTABLE_ENC_PREFIX));
        assert_eq!(decrypt_password(&upgraded).unwrap(), "LegacyDpapi#123");
    }

    #[test]
    fn test_dpapi_empty_and_legacy() {
        assert_eq!(encrypt_password("").unwrap(), "");
        assert_eq!(decrypt_password("").unwrap(), "");
        assert_eq!(decrypt_password("legacy_plain").unwrap(), "legacy_plain");
    }
}
