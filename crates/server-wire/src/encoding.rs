//! Effect's `Base64Url`, which reads and writes credentials in upstream.

use aws_lc_rs::digest;

/// Effect's `Base64Url.decode` (`effect/encoding/Base64Url.ts`): line breaks
/// are dropped, padding is optional but must be whole, and the final
/// character's unused bits are ignored.
pub fn base64url(input: &str) -> Option<Vec<u8>> {
    let stripped: Vec<u8> = input
        .bytes()
        .filter(|&b| b != b'\n' && b != b'\r')
        .collect();
    let length = stripped.len();
    let padded = stripped.last() == Some(&b'=');
    let whole = if padded {
        length.is_multiple_of(4)
    } else {
        length % 4 != 1
    };
    if !whole {
        return None;
    }
    let body = stripped
        .strip_suffix(b"==")
        .or_else(|| stripped.strip_suffix(b"="))
        .unwrap_or(&stripped);
    let codes: Vec<u8> = body.iter().map(|&b| code(b)).collect::<Option<_>>()?;
    let mut bytes = Vec::with_capacity(codes.len() * 3 / 4);
    for chunk in codes.chunks(4) {
        let c = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let word = (c(0) << 18) | (c(1) << 12) | (c(2) << 6) | c(3);
        let take = chunk.len() * 3 / 4;
        bytes.extend_from_slice(&word.to_be_bytes()[1..1 + take]);
    }
    Some(bytes)
}

fn code(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// Unpadded base64url, as Effect's `Base64Url.encode` writes it.
pub fn base64url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let word = (b(0) << 16) | (b(1) << 8) | b(2);
        for i in 0..=chunk.len() {
            text.push(char::from(ALPHABET[(word >> (18 - 6 * i) & 63) as usize]));
        }
    }
    text
}

/// SHA-256 of `bytes`, as unpadded base64url.
pub fn sha256_base64url(bytes: &[u8]) -> String {
    base64url_encode(digest::digest(&digest::SHA256, bytes).as_ref())
}

/// SHA-256 of `bytes`, as lower-case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    digest::digest(&digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_padded_and_unpadded_and_ignores_unused_bits() {
        assert_eq!(base64url("aGk").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64url("aGk=").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64url("aGl").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64url("aG\r\nk").as_deref(), Some(&b"hi"[..]));
        assert_eq!(base64url("-_8").as_deref(), Some(&[0xfb, 0xff][..]));
        assert_eq!(base64url("").as_deref(), Some(&[][..]));
    }

    #[test]
    fn refuses_what_effect_refuses() {
        for input in ["a", "aGk==", "aG=k", "a+/=", "aGk ", "a==="] {
            assert_eq!(base64url(input), None, "{input:?}");
        }
    }

    #[test]
    fn encodes_without_padding() {
        assert_eq!(base64url_encode(b"hi"), "aGk");
        assert_eq!(base64url_encode(&[0xfb, 0xff, 0xfe]), "-__-");
        assert_eq!(
            base64url(&base64url_encode(b"any bytes")).unwrap(),
            b"any bytes"
        );
    }
}
