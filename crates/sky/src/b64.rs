// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Minimal strict base64 codec: standard alphabet with padding, and the
//! URL-safe alphabet without padding used by OAuth/JWT. Decoders reject
//! whitespace, foreign alphabet characters and trailing garbage.

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(bytes: &[u8], alphabet: &[u8; 64], padding: bool) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[(triple >> 18) as usize & 63] as char);
        out.push(alphabet[(triple >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(alphabet[(triple >> 6) as usize & 63] as char);
        } else if padding {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[triple as usize & 63] as char);
        } else if padding {
            out.push('=');
        }
    }
    out
}

pub fn encode_standard(bytes: &[u8]) -> String {
    encode_with(bytes, STANDARD, true)
}

pub fn encode_url_safe(bytes: &[u8]) -> String {
    encode_with(bytes, URL_SAFE, false)
}

fn decode_with(text: &str, alphabet: &[u8; 64], padding: bool) -> Result<Vec<u8>, String> {
    let mut table = [u8::MAX; 256];
    for (index, &symbol) in alphabet.iter().enumerate() {
        table[symbol as usize] = index as u8;
    }
    let bytes = text.as_bytes();
    if padding {
        let body = bytes.iter().take_while(|&&b| b != b'=').count();
        let pads = bytes.len() - body;
        if pads > 2
            || body % 4 == 1
            || !(body + pads).is_multiple_of(4)
            || !bytes[body..].iter().all(|&b| b == b'=')
        {
            return Err("invalid base64 padding".into());
        }
    } else if bytes.len() % 4 == 1 || bytes.contains(&b'=') {
        return Err("invalid unpadded base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 3);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &byte in bytes {
        if byte == b'=' {
            break;
        }
        let value = table[byte as usize];
        if value == u8::MAX {
            return Err("invalid base64 character".into());
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // Leftover bits must be zero padding, otherwise the encoding was canonical-violating garbage.
    if bits >= 6 || (acc & ((1 << bits) - 1)) != 0 {
        return Err("non-canonical base64 trailing bits".into());
    }
    Ok(out)
}

pub fn decode_standard(text: &str) -> Result<Vec<u8>, String> {
    decode_with(text, STANDARD, true)
}

pub fn decode_url_safe(text: &str) -> Result<Vec<u8>, String> {
    decode_with(text, URL_SAFE, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        assert_eq!(encode_standard(b""), "");
        assert_eq!(encode_standard(b"f"), "Zg==");
        assert_eq!(encode_standard(b"fo"), "Zm8=");
        assert_eq!(encode_standard(b"foo"), "Zm9v");
        assert_eq!(encode_standard(b"foob"), "Zm9vYg==");
        assert_eq!(encode_standard(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_standard(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode_standard("Zm9vYmFy").unwrap(), b"foobar");
        assert_eq!(decode_standard("Zg==").unwrap(), b"f");
        assert_eq!(decode_standard("Zm8=").unwrap(), b"fo");
    }

    #[test]
    fn url_safe_roundtrip() {
        let bytes = [0xfb, 0xff, 0xfe, 0x00, 0x7f];
        let encoded = encode_url_safe(&bytes);
        assert_eq!(encoded, "-__-AH8");
        assert_eq!(decode_url_safe(&encoded).unwrap(), bytes);
        assert_eq!(encode_url_safe(b"foo"), "Zm9v");
        assert_eq!(decode_url_safe("Zm9v").unwrap(), b"foo");
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_standard("Zm9v Yg==").is_err());
        assert!(decode_standard("Zm9vYg=").is_err());
        assert!(decode_standard("Z").is_err());
        assert!(decode_standard("Zm9vYg==Zg==").is_err());
        assert!(decode_url_safe("Zm9v+").is_err());
        assert!(decode_url_safe("Zm9v=").is_err());
        assert!(decode_url_safe("Z").is_err());
        // Non-canonical trailing bits: "Zh" encodes 'f' with nonzero pad bits.
        assert!(decode_url_safe("Zh").is_err());
        assert!(decode_standard("Zh==").is_err());
    }

    #[test]
    fn empty_input() {
        assert_eq!(decode_standard("").unwrap(), b"");
        assert_eq!(decode_url_safe("").unwrap(), b"");
    }
}
