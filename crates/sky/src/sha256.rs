// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

#[cfg(test)]
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[cfg(test)]
const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[cfg(test)]
fn process_block(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for t in 0..16 {
        let chunk: [u8; 4] = block[t * 4..t * 4 + 4].try_into().unwrap();
        w[t] = u32::from_be_bytes(chunk);
    }
    for t in 16..64 {
        let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
        let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
        w[t] = w[t - 16]
            .wrapping_add(s0)
            .wrapping_add(w[t - 7])
            .wrapping_add(s1);
    }

    let mut a = state[0];
    let mut b = state[1];
    let mut c = state[2];
    let mut d = state[3];
    let mut e = state[4];
    let mut f = state[5];
    let mut g = state[6];
    let mut h = state[7];

    for t in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[t])
            .wrapping_add(w[t]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

pub fn digest(data: &[u8]) -> [u8; 32] {
    // ring selects SHA-NI on x86-64 and the ARMv8 crypto extension where
    // available, and falls back to its portable implementation elsewhere.
    // This is the hot path for every content hash in selection, sealing and
    // revision verification.
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

#[cfg(test)]
fn portable_digest(data: &[u8]) -> [u8; 32] {
    let mut state = H0;
    let chunks = data.chunks_exact(64);
    let remainder = chunks.remainder();

    for block in chunks {
        process_block(&mut state, block);
    }

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buf = [0u8; 128];
    let rem_len = remainder.len();
    buf[..rem_len].copy_from_slice(remainder);
    buf[rem_len] = 0x80;

    let pad_block_count = if rem_len < 56 {
        buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        1
    } else {
        buf[120..128].copy_from_slice(&bit_len.to_be_bytes());
        2
    };

    for block in buf[..pad_block_count * 64].as_chunks::<64>().0 {
        process_block(&mut state, block);
    }

    let mut out = [0u8; 32];
    for (i, &word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hash = digest(data);
    let mut s = String::with_capacity(64);
    for b in hash {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_and_portable_sha256_match_boundaries_and_capture_limits() {
        let mut data = Vec::with_capacity(4_194_304);
        let mut state = 0x1234_5678u32;
        for _ in 0..4_194_304 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            data.push(state as u8);
        }
        for size in [
            0, 1, 7, 55, 56, 63, 64, 65, 119, 120, 127, 128, 129, 255, 256, 4095, 4096, 4097,
            131072, 262144, 1048576, 4194304,
        ] {
            assert_eq!(
                digest(&data[..size]),
                portable_digest(&data[..size]),
                "size={size}"
            );
        }
        assert_eq!(
            hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn ring_and_portable_sha256_match_unaligned_concurrent_inputs() {
        let threads: Vec<_> = (0..8)
            .map(|offset| {
                std::thread::spawn(move || {
                    let data: Vec<_> = (0..8192).map(|i| (i * 31 + offset) as u8).collect();
                    for size in [0, 1, 55, 56, 64, 65, 1024, 4096] {
                        let bytes = &data[offset..offset + size];
                        assert_eq!(digest(bytes), portable_digest(bytes));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn test_sha256_empty() {
        assert_eq!(
            hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn test_sha256_known_abc() {
        assert_eq!(
            hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_sha256_properties_and_boundaries() {
        for size in [0, 1, 55, 56, 63, 64, 65, 128, 256, 1024] {
            let data = vec![0x42u8; size];
            let h1 = hex(&data);
            let h2 = hex(&data);
            assert_eq!(h1, h2);
            assert_eq!(h1.len(), 64);
            assert!(
                h1.chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
        }

        // Avalanche effect: different input -> different hash
        assert_ne!(hex(b"hello"), hex(b"world"));
        assert_ne!(hex(b"hello"), hex(b"Hello"));
    }
}
