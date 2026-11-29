// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Small security primitives shared by the launcher and library.

use ring::rand::{SecureRandom, SystemRandom};

/// Fills `out` with cryptographically secure random bytes.
pub fn fill_random(out: &mut [u8]) -> Result<(), String> {
    SystemRandom::new()
        .fill(out)
        .map_err(|_| "secure randomness unavailable".to_string())
}

/// Compares two byte strings in constant time relative to the length of `a`.
/// Length inequality still leaks through the early return, which is fine for
/// the fixed-length tokens and digests this client compares.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Streaming Knuth-Morris-Pratt matcher detecting a secret byte string across
/// chunk boundaries in linear time. Used to keep upstream credentials out of
/// forwarded model traffic.
pub struct SecretMatcher<'a> {
    key: &'a [u8],
    matched: usize,
    lps: Vec<usize>,
}

impl<'a> SecretMatcher<'a> {
    pub fn new(key: &'a [u8]) -> Self {
        let mut lps = vec![0; key.len()];
        let mut len = 0;
        let mut i = 1;
        while i < key.len() {
            if key[i] == key[len] {
                len += 1;
                lps[i] = len;
                i += 1;
            } else if len != 0 {
                len = lps[len - 1];
            } else {
                lps[i] = 0;
                i += 1;
            }
        }
        SecretMatcher {
            key,
            matched: 0,
            lps,
        }
    }

    /// Feeds stream bytes in order. Returns false the moment the full secret
    /// has been seen. Empty keys always report a match, mirroring the
    /// worker-side implementation.
    pub fn feed(&mut self, chunk: &[u8]) -> bool {
        if self.key.is_empty() {
            return false;
        }
        for &b in chunk {
            while self.matched > 0 && b != self.key[self.matched] {
                self.matched = self.lps[self.matched - 1];
            }
            if b == self.key[self.matched] {
                self.matched += 1;
                if self.matched == self.key.len() {
                    return false;
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_fill_produces_nonzero_bytes() {
        let mut first = [0u8; 32];
        let mut second = [0u8; 32];
        fill_random(&mut first).unwrap();
        fill_random(&mut second).unwrap();
        assert_ne!(first, [0u8; 32]);
        assert_ne!(first, second);
    }

    #[test]
    fn secret_matcher_finds_split_keys() {
        let key = b"sk-test-secret";
        let mut matcher = SecretMatcher::new(key);
        assert!(matcher.feed(b"random prefix sk-test"));
        assert!(!matcher.feed(b"-secret suffix"));
        let mut clean = SecretMatcher::new(key);
        assert!(clean.feed(b"nothing sensitive at all"));
        let mut boundary = SecretMatcher::new(key);
        assert!(boundary.feed(&key[..5]));
        assert!(!boundary.feed(&key[5..]));
    }

    #[test]
    fn ct_eq_matches_equality() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(!ct_eq(b"", b"x"));
        assert!(ct_eq(b"", b""));
        let long_a = [7u8; 64];
        let mut long_b = [7u8; 64];
        assert!(ct_eq(&long_a, &long_b));
        long_b[63] = 8;
        assert!(!ct_eq(&long_a, &long_b));
    }
}
