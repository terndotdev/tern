//! What the server sends compressed, and to whom: the web client's files, which the build
//! compressed (`scripts/compress-web.mjs`), and large answers, which are compressed here. Why it is
//! done this way is in `docs/web.md` ("What goes compressed").
//!
//! Each answer is compressed by itself and holds what one session asked for. How long a compressed
//! text is tells something of what it holds, so only answers made of threads and projects are
//! compressed, and none with a credential of tern's, a signed URL or a setting. What a thread's
//! own text can still give away is in the same place.

use std::io::{self, Write};

use flate2::Compression;
use flate2::write::GzEncoder;
use hyper::header::{self, HeaderMap};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};

/// Shorter answers stay as they are: they fit in the first packets a connection sends, so
/// compressing them makes nothing come sooner.
const LARGE: usize = 16 * 1024;

/// Of the levels 1 to 9, where a longer look stops paying: the list of 1,000 threads is a quarter
/// shorter than at the first, and only a few hundredths longer than at the last
/// (`docs/web.md`, "What goes compressed").
const LEVEL: u32 = 4;

/// A socket whose address has `compression=gzip` takes a large answer as a binary message: the
/// text message it stands for, in gzip. A client that does not ask gets text alone, as from a
/// server that does not know this.
pub(super) const SOCKET_QUERY: (&str, &str) = ("compression", "gzip");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    /// The smaller one first. Browsers take Brotli only over HTTPS, and some on this computer.
    pub(super) const BY_SIZE: [Self; 2] = [Self::Brotli, Self::Gzip];

    /// Its name in `Accept-Encoding` and `Content-Encoding`.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }

    /// What the build adds to the name of a file it compressed.
    pub(super) const fn suffix(self) -> &'static str {
        match self {
            Self::Brotli => ".br",
            Self::Gzip => ".gz",
        }
    }

    /// Whether `Accept-Encoding` takes it, by its name or else by `*`.
    pub(super) fn accepted(self, headers: &HeaderMap) -> bool {
        let mut any = false;
        for coding in headers
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
        {
            let mut parts = coding.split(';');
            let name = parts.next().unwrap_or_default().trim();
            if name.eq_ignore_ascii_case(self.name()) {
                return wanted(parts);
            }
            if name == "*" {
                any = wanted(parts);
            }
        }
        any
    }
}

/// Whether the parameters of an item in an `Accept` or `Accept-Encoding` header leave it wanted,
/// which a weight of zero does not.
pub(super) fn wanted<'a>(mut parameters: impl Iterator<Item = &'a str>) -> bool {
    parameters.all(|parameter| match parameter.trim().split_once('=') {
        Some((name, weight)) if name.eq_ignore_ascii_case("q") => {
            weight.parse::<f32>().is_ok_and(|weight| weight > 0.0)
        }
        _ => true,
    })
}

/// `text` in gzip, or `None` when it is too short to gain from it.
pub(super) fn gzip(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() < LARGE {
        return None;
    }
    let compress = || -> io::Result<Vec<u8>> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::new(LEVEL));
        encoder.write_all(text)?;
        encoder.finish()
    };
    // Writing to memory does not fail. If it did, the text itself is still right.
    compress().ok()
}

/// The message that carries `text` on a socket that asked for compression. It is compressed away
/// from the async threads, so other answers and other sockets go on meanwhile.
pub(super) async fn message(text: String) -> Message {
    if text.len() < LARGE {
        return Message::text(text);
    }
    let text = Utf8Bytes::from(text);
    let whole = text.clone();
    match tokio::task::spawn_blocking(move || gzip(whole.as_bytes())).await {
        Ok(Some(compressed)) => Message::binary(compressed),
        Ok(None) | Err(_) => Message::text(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderValue;
    use std::io::Read;

    fn accepted(values: &[&'static str]) -> Vec<&'static str> {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::ACCEPT_ENCODING, HeaderValue::from_static(value));
        }
        Encoding::BY_SIZE
            .into_iter()
            .filter(|encoding| encoding.accepted(&headers))
            .map(Encoding::name)
            .collect()
    }

    #[test]
    fn a_client_gets_only_the_encodings_it_names() {
        assert_eq!(accepted(&["gzip, deflate, br, zstd"]), ["br", "gzip"]);
        assert_eq!(accepted(&["gzip, deflate"]), ["gzip"]);
        assert_eq!(accepted(&["deflate", "BR;q=0.5"]), ["br"]);
        assert_eq!(accepted(&["*"]), ["br", "gzip"]);
        assert!(accepted(&[]).is_empty());
        assert!(accepted(&["identity"]).is_empty());
    }

    #[test]
    fn a_weight_of_zero_refuses_an_encoding() {
        assert_eq!(accepted(&["br;q=0, gzip;q=0.1"]), ["gzip"]);
        assert_eq!(accepted(&["*, br; Q=0"]), ["gzip"]);
        assert_eq!(accepted(&["br, *;q=0"]), ["br"]);
        assert!(accepted(&["gzip;q=much"]).is_empty());
    }

    #[tokio::test]
    async fn only_a_large_answer_is_compressed_and_reads_the_same() {
        let small = "a".repeat(LARGE - 1);
        assert_eq!(message(small.clone()).await, Message::text(small));
        let large = "스레드".repeat(LARGE);
        let Message::Binary(compressed) = message(large.clone()).await else {
            panic!("a large answer stayed as it is");
        };
        assert!(compressed.len() < large.len());
        let mut read = String::new();
        flate2::read::GzDecoder::new(&*compressed)
            .read_to_string(&mut read)
            .unwrap();
        assert_eq!(read, large);
    }
}
