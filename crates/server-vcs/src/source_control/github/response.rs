//! Classify HTTP and GraphQL errors as upstream's GitHub request policy does.

use std::time::{Duration, SystemTime};

use hyper::StatusCode;
use hyper::header::HeaderMap;
use serde_json::Value;

use super::{Error, Host};

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Response {
    pub(super) fn checked(self, host: &Host, graphql: bool) -> Result<Self, Error> {
        let errors = graphql
            .then(|| self.body["errors"].as_array())
            .flatten()
            .filter(|errors| !errors.is_empty());
        let remaining = header(&self.headers, "x-ratelimit-remaining");
        if self.status == StatusCode::TOO_MANY_REQUESTS
            || errors.is_some_and(|errors| {
                remaining == Some("0")
                    || errors.iter().any(|error| {
                        error["type"] == "RATE_LIMITED"
                            || error["message"].as_str().is_some_and(|text| {
                                let text = text.to_ascii_lowercase();
                                text.contains("rate limit exceeded")
                                    || text.contains("rate limit already exceeded")
                            })
                    })
            })
            || self.status == StatusCode::FORBIDDEN
                && (remaining == Some("0")
                    || names_limit(&self.body["message"])
                    || errors.is_some_and(|errors| {
                        errors.iter().any(|error| names_limit(&error["message"]))
                    }))
        {
            return Err(Error::RateLimit {
                retry_at: retry_at(&self.headers, SystemTime::now()),
            });
        }

        if self.status == StatusCode::UNAUTHORIZED {
            return Err(Error::Authentication(host.clone()));
        }
        if self.status == StatusCode::NOT_FOUND
            || errors.is_some_and(|errors| errors.iter().all(|error| error["type"] == "NOT_FOUND"))
        {
            return Err(Error::NotFound);
        }
        if !self.status.is_success() || errors.is_some() {
            return Err(Error::Response(self.status));
        }
        Ok(self)
    }

    /// The entity tag of what it answers, for a later read to name as the copy it has.
    pub(in crate::source_control) fn entity_tag(&self) -> Option<&str> {
        header(&self.headers, "etag")
    }

    /// The account's hourly quota the read counted against, as its limit and what is left of it.
    /// `None` from a host without a rate limit.
    pub(in crate::source_control) fn quota(&self) -> Option<(u64, u64)> {
        let number = |name| header(&self.headers, name)?.parse().ok();
        Some((
            number("x-ratelimit-limit")?,
            number("x-ratelimit-remaining")?,
        ))
    }
}

fn names_limit(message: &Value) -> bool {
    message.as_str().is_some_and(|text| {
        let text = text.to_ascii_lowercase();
        text.contains("rate limit") || text.contains("abuse detection mechanism")
    })
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn retry_at(headers: &HeaderMap, now: SystemTime) -> Option<u64> {
    let from_retry_after = header(headers, "retry-after").and_then(|value| {
        value
            .parse::<u64>()
            .ok()
            .and_then(|seconds| now.checked_add(Duration::from_secs(seconds)))
            .or_else(|| httpdate::parse_http_date(value).ok())
    });
    let reset = || {
        let seconds = header(headers, "x-ratelimit-reset")?.parse::<u64>().ok()?;
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
    };
    let deadline = from_retry_after.or_else(reset)?;
    (deadline > now)
        .then(|| {
            deadline
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?
                .as_millis()
                .try_into()
                .ok()
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use hyper::{StatusCode, header::HeaderValue};
    use serde_json::json;

    use super::*;

    #[test]
    fn the_quota_is_read_only_where_the_host_names_both_numbers() {
        let mut response = Response {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: json!(null),
        };
        assert_eq!(response.quota(), None);
        let headers = &mut response.headers;
        headers.insert("x-ratelimit-limit", HeaderValue::from_static("5000"));
        assert_eq!(response.quota(), None);
        let headers = &mut response.headers;
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("4957"));
        assert_eq!(response.quota(), Some((5000, 4957)));
    }

    #[test]
    fn distinguishes_forbidden_from_rate_limited() {
        let host = Host::parse("github.com").unwrap();
        let make = |status, body| Response {
            status,
            headers: HeaderMap::new(),
            body,
        };
        let mut forbidden = make(StatusCode::FORBIDDEN, json!({"message": "Forbidden"}));
        forbidden
            .headers
            .insert("retry-after", HeaderValue::from_static("30"));
        assert!(matches!(
            forbidden.checked(&host, false),
            Err(Error::Response(StatusCode::FORBIDDEN))
        ));
        let exceeded = make(
            StatusCode::OK,
            json!({"errors": [{"type": "RATE_LIMITED"}]}),
        );
        assert!(matches!(
            exceeded.checked(&host, true),
            Err(Error::RateLimit { .. })
        ));
        let absent = make(StatusCode::OK, json!({"errors": [{"type": "NOT_FOUND"}]}));
        assert!(matches!(absent.checked(&host, true), Err(Error::NotFound)));
        let unauthorized = make(StatusCode::UNAUTHORIZED, json!(null));
        assert!(matches!(
            unauthorized.checked(&host, false),
            Err(Error::Authentication(_))
        ));
        let limited = make(StatusCode::TOO_MANY_REQUESTS, json!(null));
        assert!(matches!(
            limited.checked(&host, false),
            Err(Error::RateLimit { .. })
        ));
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("30"));
        headers.insert("x-ratelimit-reset", HeaderValue::from_static("600"));
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(retry_at(&headers, now), Some(130_000));
        headers.remove("retry-after");
        assert_eq!(retry_at(&headers, now), Some(600_000));
    }
}
