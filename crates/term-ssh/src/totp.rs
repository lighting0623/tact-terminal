use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};

/// Store a Base32 TOTP secret in the local encrypted vault for a host/bastion profile.
pub fn store_totp_secret(host_id: &str, secret_base32: &str) -> Result<()> {
    let cleaned = normalize_base32(secret_base32);
    if cleaned.is_empty() {
        let _ = delete_totp_secret(host_id);
        return Ok(());
    }
    // Validate before storing so malformed secrets are caught immediately.
    let _ = base32_decode(&cleaned)?;
    crate::vault::store_totp(host_id, &cleaned)
}

/// Load a stored Base32 TOTP secret from the local encrypted vault.
pub fn load_totp_secret(host_id: &str) -> Option<String> {
    crate::vault::load_totp(host_id)
}

/// Delete a stored Base32 TOTP secret from the local encrypted vault.
pub fn delete_totp_secret(host_id: &str) -> Result<()> {
    crate::vault::delete_totp(host_id)
}

/// Generate the current 6-digit RFC 6238 TOTP code (30s period, HMAC-SHA1)
/// and return `(code, remaining_seconds)`.
pub fn generate_totp_now(secret_base32: &str) -> Result<(String, u64)> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    generate_totp_at(secret_base32, now, 30, 6)
}

/// Generate a TOTP code at an explicit Unix timestamp (seconds).
pub fn generate_totp_at(
    secret_base32: &str,
    unix_secs: u64,
    period: u64,
    digits: u32,
) -> Result<(String, u64)> {
    let key = base32_decode(&normalize_base32(secret_base32))?;
    if key.is_empty() {
        bail!("TOTP 密钥不能为空");
    }
    let step = unix_secs / period.max(1);
    let remaining = period.max(1) - (unix_secs % period.max(1));
    let digest = hmac_sha1(&key, &step.to_be_bytes());
    let offset = (digest[19] & 0x0f) as usize;
    let bin_code = (((digest[offset] & 0x7f) as u32) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);
    let modulus = 10u32.pow(digits.clamp(6, 8));
    let otp = bin_code % modulus;
    let width = digits.clamp(6, 8) as usize;
    Ok((format!("{otp:0width$}"), remaining))
}

fn normalize_base32(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '=')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn base32_decode(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for ch in input.chars() {
        let val: u32 = match ch {
            'A'..='Z' => (ch as u32) - ('A' as u32),
            '2'..='7' => (ch as u32) - ('2' as u32) + 26,
            _ => bail!("无效的 Base32 字符 '{ch}'（TOTP 密钥仅支持 A-Z 和 2-7）"),
        };
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = sha1(key);
        key_block[..20].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Vec::with_capacity(BLOCK_SIZE + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha1(&inner);

    let mut outer = Vec::with_capacity(BLOCK_SIZE + 20);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha1(&outer)
}

/// Pure-Rust SHA-1 (used strictly for RFC 6238 TOTP HMAC-SHA1).
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_test_vector_matches() {
        // RFC 6238 test secret: ASCII "12345678901234567890" -> Base32 "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let (code_8, rem) = generate_totp_at(secret, 59, 30, 8).expect("totp");
        assert_eq!(code_8, "94287082");
        assert_eq!(rem, 1);

        let (code_6, _) = generate_totp_at(secret, 59, 30, 6).expect("totp6");
        assert_eq!(code_6, "287082");

        let (code_later, _) = generate_totp_at(secret, 1_111_111_109, 30, 8).expect("totp2");
        assert_eq!(code_later, "07081804");
    }
}
