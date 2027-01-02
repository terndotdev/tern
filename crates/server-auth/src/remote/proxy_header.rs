//! What tern's tailnet helper writes before each connection it carries to the server: a PROXY
//! protocol header, version 2, that names the visitor and holds a secret. The secret says that
//! the helper wrote it, since any program on this computer can connect to a loopback address.
//! `tailnet/internal/wire` writes it, and `docs/remote-access.md` ("What the helper and the server
//! say") describes it.
//!
//! <https://www.haproxy.org/download/3.0/doc/proxy-protocol.txt>, section 2.2

use std::fmt;
use std::net::IpAddr;

use aws_lc_rs::constant_time::verify_slices_are_equal;

/// The bytes that every header starts with, and that say how long the rest is.
pub const START: usize = 16;
/// How many bytes a secret has.
pub const SECRET: usize = 32;

const SIGNATURE: &[u8] = b"\r\n\r\n\0\r\nQUIT\n";
/// Version 2 with the command PROXY: the connection is a visitor's. With LOCAL, the other command,
/// it would be the proxy's own, which the helper never makes.
const PROXIED: u8 = 0x21;
const TCP4: u8 = 0x11;
const TCP6: u8 = 0x21;
/// The type of the field with the secret, the first of those the protocol leaves to applications.
const SECRET_FIELD: u8 = 0xE0;
/// A field's type and length, which come before its value.
const FIELD_HEAD: usize = 3;
/// The most bytes that may follow the start. The helper's take 71, which leaves room for fields
/// it may add one day.
const LONGEST: usize = 512;

/// What the helper and the server share from one start of the helper to the next.
pub struct Secret([u8; SECRET]);

impl From<[u8; SECRET]> for Secret {
    fn from(bytes: [u8; SECRET]) -> Self {
        Self(bytes)
    }
}

/// Without the secret, so no log has it.
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// How many bytes of the header follow `start`, or `None` when it starts no header of the helper's.
pub fn rest(start: &[u8; START]) -> Option<usize> {
    let [.., command, family, high, low] = *start;
    let length = usize::from(u16::from_be_bytes([high, low]));
    let helpers = start.starts_with(SIGNATURE)
        && command == PROXIED
        && matches!(family, TCP4 | TCP6)
        && length <= LONGEST;
    helpers.then_some(length)
}

/// The visitor that the header of `start` and `rest` names, or `None` when it is not whole or does
/// not hold `secret`.
pub fn visitor(start: &[u8; START], rest: &[u8], secret: &Secret) -> Option<IpAddr> {
    // The visitor's address, then the one they reached and both ports, which say nothing new.
    let (address, rest) = if start[13] == TCP4 {
        let (address, rest) = rest.split_first_chunk::<4>()?;
        (IpAddr::from(*address), rest.get(4 + 4..)?)
    } else {
        let (address, rest) = rest.split_first_chunk::<16>()?;
        (IpAddr::from(*address), rest.get(16 + 4..)?)
    };
    let shown = secret_field(rest)?;
    verify_slices_are_equal(shown, &secret.0).ok()?;
    // An IPv4 address takes IPv6's form when the server listens on `::1`.
    Some(address.to_canonical())
}

/// The value of the one field with a secret. Fields of other types are passed over.
fn secret_field(mut fields: &[u8]) -> Option<&[u8]> {
    let mut secret = None;
    while !fields.is_empty() {
        let ([kind, high, low], rest) = fields.split_first_chunk::<FIELD_HEAD>()?;
        let length = usize::from(u16::from_be_bytes([*high, *low]));
        let (value, rest) = rest.split_at_checked(length)?;
        if *kind == SECRET_FIELD && secret.replace(value).is_some() {
            return None;
        }
        fields = rest;
    }
    secret
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    /// Headers the helper writes. Its own tests read the same file.
    const EXAMPLES: &str = include_str!("../../../../tailnet/testdata/proxy-headers.json");

    #[derive(Deserialize)]
    struct Example {
        visitor: std::net::SocketAddr,
        secret: String,
        header: String,
    }

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    fn examples() -> Vec<(IpAddr, Secret, Vec<u8>)> {
        let examples: Vec<Example> = serde_json::from_str(EXAMPLES).unwrap();
        examples
            .iter()
            .map(|example| {
                let secret: [u8; SECRET] = bytes(&example.secret).try_into().unwrap();
                let visitor = example.visitor.ip();
                (visitor, secret.into(), bytes(&example.header))
            })
            .collect()
    }

    /// Reads `header` as a connection's first bytes, with nothing after it.
    fn read(header: &[u8], secret: &Secret) -> Option<IpAddr> {
        let (start, after) = header.split_first_chunk::<START>()?;
        let after = after.get(..rest(start)?)?;
        visitor(start, after, secret)
    }

    /// `header` with `fields` in place of its own.
    fn with_fields(header: &[u8], fields: &[u8]) -> Vec<u8> {
        let mut changed = header[..START + 12].to_vec();
        let length = u16::try_from(12 + fields.len()).unwrap();
        changed[START - 2..START].copy_from_slice(&length.to_be_bytes());
        changed.extend_from_slice(fields);
        changed
    }

    #[test]
    fn the_helpers_headers_name_their_visitors() {
        let examples = examples();
        assert!(examples.iter().any(|(visitor, ..)| visitor.is_ipv4()));
        assert!(examples.iter().any(|(visitor, ..)| visitor.is_ipv6()));
        for (visitor, secret, header) in examples {
            assert_eq!(read(&header, &secret), Some(visitor));
        }
    }

    #[test]
    fn a_header_without_this_starts_secret_names_nobody() {
        let (_, secret, header) = examples().remove(0);
        for at in [0, SECRET - 1] {
            let mut other = secret.0;
            other[at] ^= 1;
            assert_eq!(read(&header, &other.into()), None);
        }
        let field = &header[START + 12..];
        let short = [&[SECRET_FIELD, 0, 31], &field[FIELD_HEAD..FIELD_HEAD + 31]].concat();
        let another = [&[SECRET_FIELD + 1, 0, 32], &field[FIELD_HEAD..]].concat();
        for fields in [
            &[][..],
            &[SECRET_FIELD, 0, 0],
            &short,
            &another,
            &[field, field].concat(),
        ] {
            assert_eq!(read(&with_fields(&header, fields), &secret), None);
        }
    }

    #[test]
    fn fields_the_server_does_not_know_are_passed_over() {
        let (visitor, secret, header) = examples().remove(0);
        let field = &header[START + 12..];
        let others: &[u8] = &[0x04, 0, 2, 9, 9, 0xE1, 0, 0];
        for fields in [[others, field].concat(), [field, others].concat()] {
            assert_eq!(read(&with_fields(&header, &fields), &secret), Some(visitor));
        }
    }

    #[test]
    fn a_header_cut_short_or_of_another_kind_names_nobody() {
        for (_, secret, header) in examples() {
            for length in 0..header.len() {
                assert_eq!(read(&header[..length], &secret), None, "{length} bytes");
                // Also when the header itself says that it ends there.
                if let Some(after) = length.checked_sub(START) {
                    let mut cut = header[..length].to_vec();
                    let after = u16::try_from(after).unwrap();
                    cut[START - 2..START].copy_from_slice(&after.to_be_bytes());
                    assert_eq!(read(&cut, &secret), None, "says {length} bytes");
                }
            }
            for (at, byte) in [(0, b'G'), (12, 0x20), (12, 0x11), (13, 0x00), (13, 0x12)] {
                let mut other = header.clone();
                other[at] = byte;
                assert_eq!(read(&other, &secret), None, "{byte:#x} at {at}");
            }
        }
        let request = b"GET / HTTP/1.1\r\nHost: home\r\n\r\n";
        assert_eq!(rest(request.first_chunk().unwrap()), None);
    }

    #[test]
    fn a_header_too_long_to_be_the_helpers_is_not_waited_for() {
        let (_, _, header) = examples().remove(0);
        let mut start = *header.first_chunk::<START>().unwrap();
        for (length, waited) in [(512_u16, Some(512)), (513, None), (u16::MAX, None)] {
            start[START - 2..].copy_from_slice(&length.to_be_bytes());
            assert_eq!(rest(&start), waited);
        }
    }

    #[test]
    fn a_secret_shows_itself_in_no_log() {
        assert_eq!(format!("{:?}", Secret::from([0xAB; SECRET])), "Secret");
    }
}
