//! The ID token check of a ChatGPT sign-in (`verifyIdToken` in `CodexChatGptAuth.ts`, with
//! Effect's `Jwt.verifyWithKeySet`): signed with RS256 or ES256 by a key of the issuer's set, for
//! this client, not expired.

use aws_lc_rs::signature::{self, RsaPublicKeyComponents, UnparsedPublicKey};
use serde_json::Value;
use tern_server_wire::encoding::base64url;

/// How far the clocks may disagree.
const CLOCK_TOLERANCE_SECONDS: f64 = 5.0;

/// Why a token was not accepted.
#[derive(Debug, PartialEq, Eq)]
pub enum Rejected {
    /// No key of the set can check it: the set may have rotated.
    KeyNotFound,
    Invalid,
}

/// What the sign-in reads of a verified token.
#[derive(Debug, PartialEq)]
pub struct Claims {
    pub subject: String,
    pub nonce: Option<Value>,
    pub email: Option<String>,
}

fn part(text: &str) -> Result<Value, Rejected> {
    let bytes = base64url(text).ok_or(Rejected::Invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| Rejected::Invalid)
}

/// The keys of `keys` (a JWKS) that may have signed a token with `alg` and `kid`.
fn candidates<'a>(keys: &'a Value, alg: &str, kid: Option<&str>) -> Vec<&'a Value> {
    let kty = if alg == "RS256" { "RSA" } else { "EC" };
    keys["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|key| key["kty"] == kty)
        .filter(|key| kid.is_none_or(|kid| key["kid"] == kid))
        .filter(|key| key["alg"].as_str().is_none_or(|key_alg| key_alg == alg))
        .filter(|key| key["use"].as_str().is_none_or(|usage| usage == "sig"))
        .filter(|key| alg != "ES256" || key["crv"] == "P-256")
        .collect()
}

fn verifies(key: &Value, alg: &str, message: &[u8], signature: &[u8]) -> bool {
    let field = |name: &str| key[name].as_str().and_then(base64url);
    match alg {
        "RS256" => {
            let (Some(n), Some(e)) = (field("n"), field("e")) else {
                return false;
            };
            RsaPublicKeyComponents { n, e }
                .verify(&signature::RSA_PKCS1_2048_8192_SHA256, message, signature)
                .is_ok()
        }
        "ES256" => {
            let (Some(x), Some(y)) = (field("x"), field("y")) else {
                return false;
            };
            if x.len() != 32 || y.len() != 32 {
                return false;
            }
            let mut point = Vec::with_capacity(65);
            point.push(4);
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
                .verify(message, signature)
                .is_ok()
        }
        _ => false,
    }
}

fn audience_matches(claim: &Value, audience: &str) -> bool {
    match claim {
        Value::String(single) => single == audience,
        Value::Array(many) => many.iter().any(|entry| entry == audience),
        _ => false,
    }
}

/// Checks `token` against `keys` for `issuer` and `audience` at `now` (seconds).
pub fn verify(
    token: &str,
    keys: &Value,
    issuer: &str,
    audience: &str,
    now: f64,
) -> Result<Claims, Rejected> {
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Rejected::Invalid);
    };
    let head = part(header)?;
    let alg = head["alg"].as_str().ok_or(Rejected::Invalid)?;
    if !matches!(alg, "RS256" | "ES256") {
        return Err(Rejected::Invalid);
    }
    let found = candidates(keys, alg, head["kid"].as_str());
    if found.is_empty() {
        return Err(Rejected::KeyNotFound);
    }
    let signature = base64url(signature).ok_or(Rejected::Invalid)?;
    let message = format!("{header}.{payload}");
    if !found
        .iter()
        .any(|key| verifies(key, alg, message.as_bytes(), &signature))
    {
        return Err(Rejected::Invalid);
    }
    let claims = part(payload)?;
    let expires = claims["exp"].as_f64().ok_or(Rejected::Invalid)?;
    let not_before = claims.get("nbf").map(Value::as_f64);
    if claims["iss"] != issuer
        || !audience_matches(&claims["aud"], audience)
        || now > expires + CLOCK_TOLERANCE_SECONDS
        || not_before.is_some_and(|nbf| nbf.is_none_or(|nbf| now < nbf - CLOCK_TOLERANCE_SECONDS))
    {
        return Err(Rejected::Invalid);
    }
    let subject = claims["sub"].as_str().ok_or(Rejected::Invalid)?;
    Ok(Claims {
        subject: subject.to_owned(),
        nonce: claims.get("nonce").cloned(),
        email: claims["email"].as_str().map(str::to_owned),
    })
}

/// Compare the retained, previously verified ID token with its protected
/// session. These claims never authorize a new account or replace verify().
pub(super) fn matches_saved_identity(record: &super::Record) -> bool {
    let (Some(token), Some(issuer)) = (&record.id_token, &record.issuer) else {
        return false;
    };
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !header.is_empty()
        && !signature.is_empty()
        && !issuer.is_empty()
        && part(payload).is_ok_and(|claims| {
            claims["iss"] == *issuer
                && claims["sub"] == record.subject
                && audience_matches(&claims["aud"], &record.client_id)
        })
}

#[cfg(test)]
mod tests;
