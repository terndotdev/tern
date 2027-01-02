//! DPoP proofs, checked as upstream's `verifyDpopProof`
//! (`packages/shared/src/dpop.ts`) checks them.
//!
//! Upstream also records each proof's `jti` so it cannot be used twice. The
//! check here covers everything but replay; own mode records the [`Proof`] a
//! check returns (`own::access`).

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use serde_json::{Map, Value};

use super::encoding::{base64url, sha256_base64url};
use tern_server_files::wire::js_trim;

/// How far a proof's `iat` may sit from the clock, either way
/// (`DPOP_MAX_CLOCK_SKEW_SECONDS`).
const MAX_CLOCK_SKEW_SECONDS: i64 = 300;

/// Why a proof failed: upstream's `DpopVerificationFailureCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofError {
    Missing,
    Malformed,
    KeyMismatch,
    MethodMismatch,
    UrlMismatch,
    AccessTokenHashMismatch,
    TimeWindow,
    InvalidSignature,
    Invalid,
}

/// The reason upstream reports for a failed proof (`DpopFailureReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpopFailure {
    TimeWindow,
    KeyMismatch,
    RequestMismatch,
    TokenMismatch,
    InvalidProof,
    /// The proof was used before. Only own mode, which records proofs, reports it.
    Replay,
}

impl DpopFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TimeWindow => "time_window",
            Self::KeyMismatch => "key_mismatch",
            Self::RequestMismatch => "request_mismatch",
            Self::TokenMismatch => "token_mismatch",
            Self::InvalidProof => "invalid_proof",
            Self::Replay => "replay",
        }
    }
}

impl ProofError {
    /// `mapDpopFailureReason` in `apps/server/src/auth/dpop.ts`.
    pub fn failure(self) -> DpopFailure {
        match self {
            Self::TimeWindow => DpopFailure::TimeWindow,
            Self::KeyMismatch => DpopFailure::KeyMismatch,
            Self::MethodMismatch | Self::UrlMismatch => DpopFailure::RequestMismatch,
            Self::AccessTokenHashMismatch => DpopFailure::TokenMismatch,
            Self::Missing | Self::Malformed | Self::InvalidSignature | Self::Invalid => {
                DpopFailure::InvalidProof
            }
        }
    }
}

/// What a proof must match.
pub struct Expected<'a> {
    pub method: &'a str,
    /// The request's URL, as upstream's `requestUrl` builds it.
    pub url: &'a url::Url,
    /// The key the proof must be signed with; `None` takes any key.
    pub thumbprint: Option<&'a str>,
    /// The token the proof must name; empty names none.
    pub access_token: &'a str,
    pub now_seconds: i64,
}

/// A proof that passed: what own mode records against replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub thumbprint: String,
    pub jti: String,
    pub iat: i64,
}

/// A proof's parts that decoded.
struct Decoded {
    x: String,
    y: String,
    htm: String,
    htu: String,
    ath: Option<String>,
    jti: String,
    iat: i64,
}

/// Checks `proof` against `expected`, in upstream's order.
pub fn verify(proof: Option<&str>, expected: &Expected<'_>) -> Result<Proof, ProofError> {
    let proof = proof
        .filter(|proof| !js_trim(proof).is_empty())
        .ok_or(ProofError::Missing)?;
    let parts: Vec<&str> = proof.split('.').collect();
    let [header, payload, signature] = parts[..] else {
        return Err(ProofError::Malformed);
    };
    if header.is_empty() || payload.is_empty() || signature.is_empty() {
        return Err(ProofError::Malformed);
    }
    // Upstream decodes both halves before it looks at either, and text that
    // is not base64url throws, which it reports as an invalid proof.
    let header = json_object(header).ok_or(ProofError::Invalid)?;
    let payload = json_object(payload).ok_or(ProofError::Invalid)?;
    let decoded = decode(header.as_ref(), payload.as_ref())?;

    let thumbprint = thumbprint(&decoded.x, &decoded.y);
    if expected
        .thumbprint
        .is_some_and(|expected| expected != thumbprint)
    {
        return Err(ProofError::KeyMismatch);
    }
    if decoded.htm.to_uppercase() != expected.method.to_uppercase() {
        return Err(ProofError::MethodMismatch);
    }
    let mut htu = expected.url.clone();
    htu.set_query(None);
    htu.set_fragment(None);
    if decoded.htu != htu.as_str() {
        return Err(ProofError::UrlMismatch);
    }
    if !expected.access_token.is_empty()
        && decoded.ath.as_deref() != Some(&sha256_base64url(expected.access_token.as_bytes()))
    {
        return Err(ProofError::AccessTokenHashMismatch);
    }

    let signature = base64url(signature).ok_or(ProofError::Invalid)?;
    let (x, y) = (
        base64url(&decoded.x).ok_or(ProofError::Invalid)?,
        base64url(&decoded.y).ok_or(ProofError::Invalid)?,
    );
    if x.len() != 32 || y.len() != 32 {
        return Err(ProofError::Invalid);
    }
    let public_key = [&[0x04][..], &x, &y].concat();
    let signed = &proof[..proof.len() - parts[2].len() - 1];
    // noble's p256 accepts high-S signatures, and so does aws-lc-rs.
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public_key)
        .verify(signed.as_bytes(), &signature)
        .map_err(|_| ProofError::InvalidSignature)?;

    if (expected.now_seconds - decoded.iat).abs() > MAX_CLOCK_SKEW_SECONDS {
        return Err(ProofError::TimeWindow);
    }
    Ok(Proof {
        thumbprint,
        jti: decoded.jti,
        iat: decoded.iat,
    })
}

/// A base64url JSON text, `None` when it is not base64url (upstream throws).
/// `Some(None)` when it decodes but is not a JSON object.
fn json_object(part: &str) -> Option<Option<Map<String, Value>>> {
    let bytes = base64url(part)?;
    // `TextDecoder` replaces bytes that are not UTF-8 rather than fail.
    Some(
        match serde_json::from_str(&String::from_utf8_lossy(&bytes)) {
            Ok(Value::Object(object)) => Some(object),
            _ => None,
        },
    )
}

/// The header and payload schemas of `verifyDpopProof`. Either failing is a
/// malformed proof.
fn decode(
    header: Option<&Map<String, Value>>,
    payload: Option<&Map<String, Value>>,
) -> Result<Decoded, ProofError> {
    let string = |object: &Map<String, Value>, key: &str| {
        object.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let non_empty = |object: &Map<String, Value>, key: &str| {
        string(object, key).filter(|value| !value.is_empty())
    };
    let header = header.ok_or(ProofError::Malformed)?;
    let jwk = header
        .get("jwk")
        .and_then(Value::as_object)
        .ok_or(ProofError::Malformed)?;
    let header_fits = string(header, "typ").as_deref() == Some("dpop+jwt")
        && string(header, "alg").as_deref() == Some("ES256")
        && string(jwk, "kty").as_deref() == Some("EC")
        && string(jwk, "crv").as_deref() == Some("P-256")
        && !jwk.contains_key("d");
    let (Some(x), Some(y), true) = (non_empty(jwk, "x"), non_empty(jwk, "y"), header_fits) else {
        return Err(ProofError::Malformed);
    };
    let payload = payload.ok_or(ProofError::Malformed)?;
    let ath = match payload.get("ath") {
        None => None,
        Some(Value::String(ath)) => Some(ath.clone()),
        Some(_) => return Err(ProofError::Malformed),
    };
    let iat = payload
        .get("iat")
        .and_then(Value::as_f64)
        .filter(|iat| iat.fract() == 0.0 && iat.abs() <= 9_007_199_254_740_991.0)
        .ok_or(ProofError::Malformed)?;
    let (Some(htm), Some(htu)) = (non_empty(payload, "htm"), non_empty(payload, "htu")) else {
        return Err(ProofError::Malformed);
    };
    let Some(jti) = non_empty(payload, "jti") else {
        return Err(ProofError::Malformed);
    };
    Ok(Decoded {
        x,
        y,
        htm,
        htu,
        ath,
        jti,
        iat: iat as i64,
    })
}

/// The JWK thumbprint (RFC 7638) upstream binds sessions to:
/// `computeDpopJwkThumbprint`, SHA-256 over the sorted public members.
pub fn thumbprint(x: &str, y: &str) -> String {
    #[expect(
        clippy::expect_used,
        reason = "a str is valid UTF-8 and serde_json writes it to an in-memory String with no fallible fields"
    )]
    let json = |text: &str| serde_json::to_string(text).expect("a string serializes");
    let input = format!(
        r#"{{"crv":"P-256","kty":"EC","x":{},"y":{}}}"#,
        json(x),
        json(y)
    );
    sha256_base64url(input.as_bytes())
}
