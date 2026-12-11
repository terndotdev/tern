//! `sourceControl.starred` and `sourceControl.star`: whether the server's GitHub account has
//! starred a repository, and starring it.
//!
//! Upstream answers `false` for every failure. tern answers `true` or `false` only when GitHub
//! says so (204 for starred, 404 for not), and fails with a reason the client can tell apart
//! otherwise: no credential, a credential that may not star, the rate limit, no network, or
//! something else.

use hyper::{Method, StatusCode};
use serde_json::{Value, json};

use super::{Api, Client, Error, Host, Response};

const TAG: &str = "SourceControlStarError";

/// What the client asks about, or does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Starred,
    Star,
}

fn failure(host: &str, reason: &str, detail: &str) -> Value {
    json!({
        "_tag": TAG, "provider": "github", "host": host,
        "reason": reason, "detail": detail
    })
}

/// `user/starred/<owner>/<name>` for `owner/name`, or `None` for anything else. GitHub's owner
/// and repository names are ASCII letters, digits, `-`, `_` and `.`; "." and ".." would leave
/// the path.
fn starred_path(repository: &str) -> Option<String> {
    let mut segments = repository.split('/');
    let (Some(owner), Some(name), None) = (segments.next(), segments.next(), segments.next())
    else {
        return None;
    };
    let valid = |segment: &str| {
        !matches!(segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (valid(owner) && valid(name)).then(|| format!("/user/starred/{owner}/{name}"))
}

/// What GitHub's answer means for `ask`: the status of a response that passed
/// [`Response::checked`], or why the request failed.
fn answer(ask: Ask, host: &Host, result: Result<StatusCode, Error>) -> Result<Value, Value> {
    let host = host.as_str();
    let fail = |reason: &str, detail: &str| Err(failure(host, reason, detail));
    match result {
        Ok(status) if status.is_success() => Ok(Value::Bool(true)),
        // A success other than 2xx is not one GitHub sends here.
        Ok(status) => fail("failed", &format!("GitHub answered HTTP {status}.")),
        Err(Error::NotFound) if ask == Ask::Starred => Ok(Value::Bool(false)),
        Err(Error::NotFound) => fail(
            "not-allowed",
            "GitHub could not find the repository, or the credential cannot see it.",
        ),
        Err(Error::NotSignedIn(_)) => fail(
            "signed-out",
            "This server has no GitHub credential for the host.",
        ),
        Err(Error::Authentication(_)) => fail("not-allowed", "GitHub refused the credential."),
        Err(Error::Response(status))
            if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED =>
        {
            fail(
                "not-allowed",
                "The GitHub credential is not allowed to read or change stars.",
            )
        }
        Err(Error::RateLimit { .. }) => fail("rate-limited", "GitHub's rate limit is used up."),
        Err(Error::Transport | Error::Timeout) => fail("offline", "Could not reach GitHub."),
        Err(error) => fail("failed", &error.to_string()),
    }
}

impl Client {
    /// Answers `sourceControl.starred` or `sourceControl.star` for `input`, upstream's
    /// `SourceControlStarredInput`.
    pub(in crate::source_control) async fn star_call(
        &self,
        method: &str,
        input: &Value,
    ) -> Result<Value, Value> {
        let shown = input["host"].as_str().unwrap_or_default();
        let ask = match method {
            "sourceControl.starred" => Ask::Starred,
            "sourceControl.star" => Ask::Star,
            _ => return Err(failure(shown, "failed", "Unknown star operation.")),
        };
        if input["provider"] != "github" {
            return Err(failure(
                shown,
                "failed",
                "Only GitHub repositories can be starred.",
            ));
        }
        let host = Host::parse(shown)
            .map_err(|_| failure(shown, "failed", "The GitHub host is not valid."))?;
        let path = input["repository"]
            .as_str()
            .and_then(|repository| starred_path(repository.trim()))
            .ok_or_else(|| {
                failure(
                    host.as_str(),
                    "failed",
                    "The repository must be written as owner/name.",
                )
            })?;
        let method = match ask {
            Ask::Starred => Method::GET,
            Ask::Star => Method::PUT,
        };
        let result = self
            .request(&host, Api::Rest(&path), method, None)
            .await
            .map(|response: Response| response.status);
        answer(ask, &host, result)
    }
}

#[cfg(test)]
mod tests {
    use hyper::header::{HeaderMap, HeaderValue};

    use super::*;

    fn host() -> Host {
        Host::parse("github.com").unwrap()
    }

    /// What `ask` answers when GitHub responds with `status` and `headers`.
    fn on(ask: Ask, status: u16, headers: &[(&'static str, &'static str)]) -> Result<Value, Value> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, HeaderValue::from_static(value));
        }
        let response = Response {
            status: StatusCode::from_u16(status).unwrap(),
            headers: map,
            body: Value::Null,
        };
        answer(
            ask,
            &host(),
            response
                .checked(&host(), false)
                .map(|response| response.status),
        )
    }

    fn reason(result: Result<Value, Value>) -> String {
        result.unwrap_err()["reason"].as_str().unwrap().to_owned()
    }

    #[test]
    fn only_github_says_whether_it_is_starred() {
        assert_eq!(on(Ask::Starred, 204, &[]), Ok(Value::Bool(true)));
        assert_eq!(on(Ask::Starred, 404, &[]), Ok(Value::Bool(false)));
        assert_eq!(on(Ask::Star, 204, &[]), Ok(Value::Bool(true)));
    }

    #[test]
    fn a_failed_check_is_not_read_as_not_starred() {
        for ask in [Ask::Starred, Ask::Star] {
            assert_eq!(reason(on(ask, 401, &[])), "not-allowed");
            assert_eq!(reason(on(ask, 403, &[])), "not-allowed");
            assert_eq!(
                reason(on(ask, 403, &[("x-ratelimit-remaining", "0")])),
                "rate-limited"
            );
            assert_eq!(reason(on(ask, 429, &[])), "rate-limited");
            assert_eq!(reason(on(ask, 500, &[])), "failed");
            for error in [Error::Transport, Error::Timeout] {
                assert_eq!(reason(answer(ask, &host(), Err(error))), "offline");
            }
            assert_eq!(
                reason(answer(ask, &host(), Err(Error::NotSignedIn(host())))),
                "signed-out"
            );
            assert_eq!(
                reason(answer(ask, &host(), Err(Error::CredentialLookup(host())))),
                "failed"
            );
        }
        // A star that GitHub cannot find the repository for did not happen.
        assert_eq!(reason(on(Ask::Star, 404, &[])), "not-allowed");
    }

    #[test]
    fn only_owner_and_name_make_a_path() {
        assert_eq!(
            starred_path("terndotdev/tern").as_deref(),
            Some("/user/starred/terndotdev/tern")
        );
        for invalid in [
            "tern",
            "a/b/c",
            "/tern",
            "terndotdev/",
            "../tern",
            "a/..",
            "a/b?c",
            "a/b c",
        ] {
            assert_eq!(starred_path(invalid), None, "{invalid}");
        }
    }
}
