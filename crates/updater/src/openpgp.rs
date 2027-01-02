//! Checks a release's `SHA256SUMS-macos.sig` against the release key tern
//! pins, without GnuPG.
//!
//! Only what the release key makes is read (RFC 9580): a version 4 Ed25519
//! public key, the legacy EdDSA form GnuPG writes (algorithm 22) or the newer
//! one (27), and a version 4 binary detached signature over SHA-256 or
//! SHA-512. Anything else is refused, never guessed at.

use aws_lc_rs::digest;
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine as _;

/// The release key's public half, as `tern-release.asc` ships it with every
/// release.
const RELEASE_KEY: &str = include_str!("../keys/tern-release.asc");
/// Its primary fingerprint, which `.github/release-platforms.json` pins.
pub const RELEASE_FINGERPRINT: &str = "B79637B70295E3DE97E0E815729C56339AF5D111";

const TAG_SIGNATURE: u8 = 2;
const TAG_PUBLIC_KEY: u8 = 6;
const ALGORITHM_EDDSA_LEGACY: u8 = 22;
const ALGORITHM_ED25519: u8 = 27;
const HASH_SHA256: u8 = 8;
const HASH_SHA512: u8 = 10;
/// The OID GnuPG names Ed25519 by in a legacy EdDSA key.
const OID_ED25519: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0xDA, 0x47, 0x0F, 0x01];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("the release key built into tern is invalid: {0}")]
    Key(&'static str),
    #[error("the signature is malformed: {0}")]
    Malformed(&'static str),
    #[error("the signature uses {0}, which tern does not accept")]
    Unsupported(&'static str),
    #[error("the signature was made by another key")]
    OtherKey,
    #[error("the signature has expired")]
    Expired,
    #[error("the signature does not match the file")]
    Mismatch,
}

/// An Ed25519 public key and its OpenPGP fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    pub fingerprint: [u8; 20],
    pub key: [u8; 32],
}

impl PublicKey {
    pub fn fingerprint_hex(&self) -> String {
        self.fingerprint
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect()
    }
}

/// The pinned release key, read from the key tern carries and checked
/// against the pinned fingerprint.
pub fn release_key() -> Result<PublicKey, SignatureError> {
    let key = parse_armored_key(RELEASE_KEY)?;
    if key.fingerprint_hex() != RELEASE_FINGERPRINT {
        return Err(SignatureError::Key("its fingerprint is not the pinned one"));
    }
    Ok(key)
}

/// Checks `signature`, a binary detached signature, over `data` with `key`.
/// `now` is seconds since the Unix epoch, for the signature's expiry.
pub fn verify(
    key: &PublicKey,
    data: &[u8],
    signature: &[u8],
    now: u64,
) -> Result<(), SignatureError> {
    let (tag, body, rest) = packet(signature).map_err(SignatureError::Malformed)?;
    if tag != TAG_SIGNATURE {
        return Err(SignatureError::Malformed("it is not a signature packet"));
    }
    if !rest.is_empty() {
        return Err(SignatureError::Malformed("it holds more than one packet"));
    }
    let mut reader = Reader(body);
    let version = reader.byte()?;
    if version != 4 {
        return Err(SignatureError::Unsupported(
            "a signature version other than 4",
        ));
    }
    // 0x00: a signature of a binary document.
    if reader.byte()? != 0x00 {
        return Err(SignatureError::Unsupported(
            "a signature type other than binary",
        ));
    }
    let algorithm = reader.byte()?;
    if algorithm != ALGORITHM_EDDSA_LEGACY && algorithm != ALGORITHM_ED25519 {
        return Err(SignatureError::Unsupported(
            "an algorithm other than Ed25519",
        ));
    }
    let hash = match reader.byte()? {
        HASH_SHA256 => &digest::SHA256,
        HASH_SHA512 => &digest::SHA512,
        _ => {
            return Err(SignatureError::Unsupported(
                "a hash other than SHA-256 or SHA-512",
            ));
        }
    };
    let hashed_length = usize::from(reader.u16()?);
    let hashed = reader.take(hashed_length)?;
    // The signed part: everything up to and including the hashed subpackets.
    let signed = &body[..6 + hashed_length];
    let unhashed_length = usize::from(reader.u16()?);
    let unhashed = reader.take(unhashed_length)?;
    let left = reader.take(2)?;
    let raw = if algorithm == ALGORITHM_EDDSA_LEGACY {
        let r = reader.mpi()?;
        let s = reader.mpi()?;
        let mut raw = [0u8; 64];
        raw[32 - r.len()..32].copy_from_slice(r);
        raw[64 - s.len()..].copy_from_slice(s);
        raw
    } else {
        let mut raw = [0u8; 64];
        raw.copy_from_slice(reader.take(64)?);
        raw
    };
    if !reader.0.is_empty() {
        return Err(SignatureError::Malformed(
            "it has bytes after the signature",
        ));
    }

    let created = check_hashed_subpackets(hashed, key, now)?;
    // An issuer named outside the signed part is only a hint, but a hint
    // that names another key means the wrong key signed.
    check_unhashed_issuer(unhashed, key)?;
    if created.is_none() {
        return Err(SignatureError::Malformed("it has no creation time"));
    }

    let mut context = digest::Context::new(hash);
    context.update(data);
    context.update(signed);
    context.update(&[0x04, 0xFF]);
    let length = u32::try_from(signed.len())
        .map_err(|_| SignatureError::Malformed("its signed part is too long"))?;
    context.update(&length.to_be_bytes());
    let hashed_value = context.finish();
    if hashed_value.as_ref()[..2] != *left {
        return Err(SignatureError::Mismatch);
    }
    UnparsedPublicKey::new(&ED25519, key.key)
        .verify(hashed_value.as_ref(), &raw)
        .map_err(|_| SignatureError::Mismatch)
}

/// Reads the hashed subpackets: the creation time, an expiry, and the issuer
/// when it is named. A critical subpacket tern does not know refuses the
/// signature, as the standard asks.
fn check_hashed_subpackets(
    mut area: &[u8],
    key: &PublicKey,
    now: u64,
) -> Result<Option<u64>, SignatureError> {
    let mut created = None;
    let mut lifetime = None;
    while !area.is_empty() {
        let Subpacket {
            kind,
            critical,
            data,
            rest,
        } = subpacket(area)?;
        area = rest;
        match kind {
            2 => created = Some(u64::from(be32(data)?)),
            3 => lifetime = Some(u64::from(be32(data)?)),
            16 => check_issuer_id(data, key)?,
            33 => check_issuer_fingerprint(data, key)?,
            _ if critical => {
                return Err(SignatureError::Unsupported(
                    "a critical subpacket tern does not know",
                ));
            }
            _ => {}
        }
    }
    if let (Some(created), Some(lifetime)) = (created, lifetime)
        && lifetime != 0
        && now >= created.saturating_add(lifetime)
    {
        return Err(SignatureError::Expired);
    }
    Ok(created)
}

fn check_unhashed_issuer(mut area: &[u8], key: &PublicKey) -> Result<(), SignatureError> {
    while !area.is_empty() {
        let Subpacket {
            kind, data, rest, ..
        } = subpacket(area)?;
        area = rest;
        match kind {
            16 => check_issuer_id(data, key)?,
            33 => check_issuer_fingerprint(data, key)?,
            _ => {}
        }
    }
    Ok(())
}

fn check_issuer_id(data: &[u8], key: &PublicKey) -> Result<(), SignatureError> {
    // A version 4 key ID is the fingerprint's last eight bytes.
    if data != &key.fingerprint[12..] {
        return Err(SignatureError::OtherKey);
    }
    Ok(())
}

fn check_issuer_fingerprint(data: &[u8], key: &PublicKey) -> Result<(), SignatureError> {
    match data.split_first() {
        Some((4, fingerprint)) if fingerprint == key.fingerprint => Ok(()),
        Some((4, _)) => Err(SignatureError::OtherKey),
        _ => Err(SignatureError::Unsupported(
            "an issuer key version other than 4",
        )),
    }
}

/// One subpacket: its type, whether it is critical, its data and what
/// follows it.
struct Subpacket<'a> {
    kind: u8,
    critical: bool,
    data: &'a [u8],
    rest: &'a [u8],
}

fn subpacket(area: &[u8]) -> Result<Subpacket<'_>, SignatureError> {
    let malformed = SignatureError::Malformed("a subpacket is cut short");
    let (&first, rest) = area.split_first().ok_or(malformed.clone())?;
    let (length, rest) = match first {
        0..=191 => (usize::from(first), rest),
        192..=254 => {
            let (&second, rest) = rest.split_first().ok_or(malformed.clone())?;
            (
                ((usize::from(first) - 192) << 8) + usize::from(second) + 192,
                rest,
            )
        }
        255 => {
            let bytes = rest.get(..4).ok_or(malformed.clone())?;
            let length = usize::try_from(be32(bytes)?).map_err(|_| malformed.clone())?;
            (length, &rest[4..])
        }
    };
    if length == 0 || rest.len() < length {
        return Err(malformed);
    }
    let (body, rest) = rest.split_at(length);
    let (&kind, data) = body.split_first().ok_or(malformed)?;
    Ok(Subpacket {
        kind: kind & 0x7F,
        critical: kind & 0x80 != 0,
        data,
        rest,
    })
}

fn be32(bytes: &[u8]) -> Result<u32, SignatureError> {
    let bytes: [u8; 4] = bytes
        .try_into()
        .map_err(|_| SignatureError::Malformed("a number is not four bytes"))?;
    Ok(u32::from_be_bytes(bytes))
}

/// One OpenPGP packet: its tag, its body and what follows it.
fn packet(bytes: &[u8]) -> Result<(u8, &[u8], &[u8]), &'static str> {
    let (&header, rest) = bytes.split_first().ok_or("it is empty")?;
    if header & 0x80 == 0 {
        return Err("it does not start with a packet");
    }
    let (tag, length, rest) = if header & 0x40 != 0 {
        let tag = header & 0x3F;
        let (&first, rest) = rest.split_first().ok_or("its length is cut short")?;
        match first {
            0..=191 => (tag, usize::from(first), rest),
            192..=223 => {
                let (&second, rest) = rest.split_first().ok_or("its length is cut short")?;
                (
                    tag,
                    ((usize::from(first) - 192) << 8) + usize::from(second) + 192,
                    rest,
                )
            }
            255 => {
                let bytes: [u8; 4] = rest
                    .get(..4)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or("its length is cut short")?;
                let length =
                    usize::try_from(u32::from_be_bytes(bytes)).map_err(|_| "it is too long")?;
                (tag, length, &rest[4..])
            }
            _ => return Err("it has a partial length"),
        }
    } else {
        let tag = (header >> 2) & 0x0F;
        let size = match header & 0x03 {
            0 => 1,
            1 => 2,
            2 => 4,
            _ => return Err("it has an indeterminate length"),
        };
        let bytes = rest.get(..size).ok_or("its length is cut short")?;
        let length = bytes
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        (tag, length, &rest[size..])
    };
    if rest.len() < length {
        return Err("it is cut short");
    }
    let (body, rest) = rest.split_at(length);
    Ok((tag, body, rest))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], SignatureError> {
        if self.0.len() < count {
            return Err(SignatureError::Malformed("it is cut short"));
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, SignatureError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, SignatureError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    /// A multiprecision integer of at most 32 bytes, without its length.
    fn mpi(&mut self) -> Result<&'a [u8], SignatureError> {
        let bits = usize::from(self.u16()?);
        let value = self.take(bits.div_ceil(8))?;
        if value.len() > 32 {
            return Err(SignatureError::Malformed("an Ed25519 value is too long"));
        }
        Ok(value)
    }
}

/// Reads the primary key of an armored public key block.
pub fn parse_armored_key(armored: &str) -> Result<PublicKey, SignatureError> {
    let bytes = dearmor(armored).map_err(SignatureError::Key)?;
    let (tag, body, _) = packet(&bytes).map_err(SignatureError::Key)?;
    if tag != TAG_PUBLIC_KEY {
        return Err(SignatureError::Key("it does not start with a public key"));
    }
    let mut reader = Reader(body);
    let bad = |_| SignatureError::Key("its key packet is cut short");
    if reader.byte().map_err(bad)? != 4 {
        return Err(SignatureError::Key("it is not a version 4 key"));
    }
    reader.take(4).map_err(bad)?;
    let key: [u8; 32] = match reader.byte().map_err(bad)? {
        ALGORITHM_EDDSA_LEGACY => {
            let oid_length = usize::from(reader.byte().map_err(bad)?);
            if reader.take(oid_length).map_err(bad)? != OID_ED25519 {
                return Err(SignatureError::Key("it is not an Ed25519 key"));
            }
            // The point is one 0x40 byte, then the 32-byte key.
            let point = reader.mpi_point().map_err(bad)?;
            match point.split_first() {
                Some((0x40, key)) => key
                    .try_into()
                    .map_err(|_| SignatureError::Key("its Ed25519 point is not 32 bytes"))?,
                _ => {
                    return Err(SignatureError::Key(
                        "its Ed25519 point is not in native form",
                    ));
                }
            }
        }
        ALGORITHM_ED25519 => reader
            .take(32)
            .map_err(bad)?
            .try_into()
            .map_err(|_| SignatureError::Key("its Ed25519 key is not 32 bytes"))?,
        _ => return Err(SignatureError::Key("it is not an Ed25519 key")),
    };
    if !reader.0.is_empty() {
        return Err(SignatureError::Key("its key packet has trailing bytes"));
    }
    let length = u16::try_from(body.len()).map_err(|_| SignatureError::Key("it is too long"))?;
    let mut context = digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY);
    context.update(&[0x99]);
    context.update(&length.to_be_bytes());
    context.update(body);
    let fingerprint = context
        .finish()
        .as_ref()
        .try_into()
        .map_err(|_| SignatureError::Key("its fingerprint is not 20 bytes"))?;
    Ok(PublicKey { fingerprint, key })
}

impl<'a> Reader<'a> {
    /// A multiprecision integer that holds a point: 33 bytes for Ed25519.
    fn mpi_point(&mut self) -> Result<&'a [u8], SignatureError> {
        let bits = usize::from(self.u16()?);
        self.take(bits.div_ceil(8))
    }
}

/// The bytes of an ASCII-armored block, with its CRC-24 checked when it has
/// one.
fn dearmor(armored: &str) -> Result<Vec<u8>, &'static str> {
    let mut lines = armored.lines().map(str::trim_end);
    lines
        .by_ref()
        .find(|line| line.starts_with("-----BEGIN PGP "))
        .ok_or("it has no armor header")?;
    // Header lines such as "Comment:" end at the first empty line.
    for line in lines.by_ref() {
        if line.is_empty() {
            break;
        }
    }
    let mut text = String::new();
    let mut checksum = None;
    for line in lines {
        if line.starts_with("-----END PGP ") {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map_err(|_| "its body is not base64")?;
            if let Some(checksum) = checksum {
                let expected = base64::engine::general_purpose::STANDARD
                    .decode(checksum)
                    .map_err(|_| "its checksum is not base64")?;
                let crc = crc24(&bytes).to_be_bytes();
                if expected != crc[1..] {
                    return Err("its checksum does not match");
                }
            }
            return Ok(bytes);
        }
        if let Some(sum) = line.strip_prefix('=') {
            checksum = Some(sum.to_owned());
        } else {
            text.push_str(line);
        }
    }
    Err("it has no armor footer")
}

fn crc24(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0x00B7_04CE;
    for &byte in bytes {
        crc ^= u32::from(byte) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x0100_0000 != 0 {
                crc ^= 0x0186_4CFB;
            }
        }
    }
    crc & 0x00FF_FFFF
}

#[cfg(test)]
mod tests;
