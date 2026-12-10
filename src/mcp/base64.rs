//! Base64 (RFC 4648 §4, the standard alphabet with `=` padding and no line breaks) for the
//! screenshot an MCP tool result carries (doc/phase4.md P4-D2).
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "used by the MCP server, added in the next phase (doc/phase4.md M3)"
    )
)]

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encode `bytes` as padded standard Base64.
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        // Each index is masked to 6 bits, so it is always in range.
        let sextet = |shift: u32| char::from(ALPHABET[((n >> shift) & 0x3f) as usize]);
        out.push(sextet(18));
        out.push(sextet(12));
        out.push(if chunk.len() > 1 { sextet(6) } else { '=' });
        out.push(if chunk.len() > 2 { sextet(0) } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small decoder, only to prove that `encode` round-trips.
    fn decode(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 4, 0, "padded length");
        let value = |c: u8| -> u32 {
            ALPHABET
                .iter()
                .position(|&a| a == c)
                .unwrap_or_else(|| panic!("not in the alphabet: {c}")) as u32
        };
        let mut out = Vec::new();
        for quad in s.as_bytes().chunks(4) {
            let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
            assert!(pad <= 2);
            let mut n = 0u32;
            for &c in &quad[..4 - pad] {
                n = (n << 6) | value(c);
            }
            n <<= 6 * pad as u32;
            let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            out.extend_from_slice(&bytes[..3 - pad]);
        }
        out
    }

    #[test]
    fn rfc4648_test_vectors() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(input.as_bytes()), expected, "{input:?}");
        }
    }

    #[test]
    fn every_byte_value_round_trips() {
        let all: Vec<u8> = (0..=255).collect();
        for len in 0..=all.len() {
            let encoded = encode(&all[..len]);
            assert_eq!(decode(&encoded), &all[..len], "prefix of {len} bytes");
        }
        // The rotated sequence puts every value into every position of a 3-byte group.
        for shift in 1..3 {
            let rotated: Vec<u8> = all.iter().map(|b| b.wrapping_add(shift)).collect();
            assert_eq!(decode(&encode(&rotated)), rotated);
        }
        let png_signature = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
        assert_eq!(encode(&png_signature), "iVBORw0KGgo=");
    }

    #[test]
    fn output_is_one_unbroken_padded_line() {
        let big = vec![0xffu8; 1000];
        let s = encode(&big);
        assert_eq!(s.len(), 1336);
        assert!(!s.contains(['\n', '\r', ' ']));
        assert!(s.ends_with('='));
    }
}
