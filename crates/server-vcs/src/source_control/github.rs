//! GitHub's API transport. Credentials and API endpoints come from the same
//! validated forge host. A request does not follow redirects.

mod credentials;
mod http;
mod response;

use hyper::{Method, Uri};
use serde_json::Value;

pub use self::credentials::Credentials;
pub use self::http::{Http, load_roots};
pub use self::response::Response;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Host(String);

impl Host {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let name = raw.trim().to_ascii_lowercase();
        let domain = match name.split_once(':') {
            Some((domain, port)) if port.parse::<u16>().is_ok_and(|port| port != 0) => domain,
            Some(_) => return Err(Error::InvalidHost),
            None => &name,
        };
        let valid = domain.len() <= 253
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        valid.then_some(Self(name)).ok_or(Error::InvalidHost)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn dotcom(&self) -> bool {
        self.0 == "github.com" || self.0.ends_with(".ghe.com")
    }

    fn uri(&self, api: Api<'_>) -> Result<Uri, Error> {
        let (authority, path) = match (self.dotcom(), api) {
            (true, Api::Rest(path)) => (format!("api.{}", self.0), path.to_owned()),
            (true, Api::Graphql) => (format!("api.{}", self.0), "/graphql".to_owned()),
            (false, Api::Rest(path)) => (self.0.clone(), format!("/api/v3{path}")),
            (false, Api::Graphql) => (self.0.clone(), "/api/graphql".to_owned()),
        };
        Uri::builder()
            .scheme("https")
            .authority(authority)
            .path_and_query(path)
            .build()
            .map_err(|_| Error::InvalidRequest)
    }
}

#[derive(Clone, Copy)]
enum Api<'a> {
    Rest(&'a str),
    Graphql,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid GitHub host")]
    InvalidHost,
    #[error("invalid GitHub API request")]
    InvalidRequest,
    #[error("no GitHub credential for {0}")]
    NotSignedIn(Host),
    #[error("GitHub CLI credential lookup failed for {0}")]
    CredentialLookup(Host),
    #[error("GitHub CLI credential lookup timed out for {0}")]
    CredentialTimeout(Host),
    /// A token the settings name in a secret provider could not be read.
    #[error("{0}")]
    SecretUnresolved(String),
    #[error("could not load GitHub TLS roots")]
    TlsRoots,
    #[error("no trusted TLS roots for the GitHub API")]
    NoTlsRoots,
    #[error("GitHub API request failed")]
    Transport,
    #[error("GitHub API request timed out")]
    Timeout,
    #[error("GitHub API response exceeds the size limit")]
    ResponseTooLarge,
    #[error("GitHub API returned invalid JSON")]
    InvalidJson,
    #[error("GitHub refused the credential for {0}")]
    Authentication(Host),
    #[error("GitHub could not find the requested resource, or the credential cannot see it.")]
    NotFound,
    #[error("GitHub API rate limit exceeded")]
    RateLimit { retry_at: Option<u64> },
    #[error("GitHub returned HTTP {0} or a GraphQL error")]
    Response(hyper::StatusCode),
}

impl std::fmt::Display for Host {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.0)
    }
}

pub struct Client {
    http: Http,
    credentials: Credentials,
}

impl Client {
    pub fn new(http: Http, credentials: Credentials) -> Self {
        Self { http, credentials }
    }

    pub(in crate::source_control) async fn has_cli_credential(&self, host: &Host) -> bool {
        self.credentials.token(host).await.is_ok()
    }

    pub async fn get(&self, host: &Host, path: &str) -> Result<Response, Error> {
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(Error::InvalidRequest);
        }
        self.request(host, Api::Rest(path), Method::GET, None).await
    }

    /// A GET whose answer may be at most `max_bytes` long.
    pub async fn get_limited(
        &self,
        host: &Host,
        path: &str,
        max_bytes: usize,
    ) -> Result<Response, Error> {
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(Error::InvalidRequest);
        }
        let url = host.uri(Api::Rest(path))?;
        let authorized = self.authorize(host).await?;
        authorized
            .http
            .send(
                url,
                Method::GET,
                authorized.authorization.clone(),
                None,
                max_bytes,
            )
            .await?
            .checked(host, false)
    }

    pub(super) async fn post(
        &self,
        host: &Host,
        path: &str,
        body: Value,
    ) -> Result<Response, Error> {
        self.request(host, Api::Rest(path), Method::POST, Some(body))
            .await
    }

    pub async fn graphql(
        &self,
        host: &Host,
        query: &str,
        variables: Value,
    ) -> Result<Response, Error> {
        let body = serde_json::json!({ "query": query, "variables": variables });
        self.request(host, Api::Graphql, Method::POST, Some(body))
            .await
    }

    pub(in crate::source_control) async fn authorize<'a>(
        &'a self,
        host: &'a Host,
    ) -> Result<Authorized<'a>, Error> {
        let token = self.credentials.token(host).await?;
        let mut authorization =
            hyper::header::HeaderValue::from_str(&format!("Bearer {}", token.as_str()))
                .map_err(|_| Error::CredentialLookup(host.clone()))?;
        authorization.set_sensitive(true);
        Ok(Authorized {
            http: &self.http,
            host,
            authorization,
        })
    }

    async fn request(
        &self,
        host: &Host,
        api: Api<'_>,
        method: Method,
        body: Option<Value>,
    ) -> Result<Response, Error> {
        // Validate the endpoint before asking gh for a credential.
        let url = host.uri(api)?;
        self.authorize(host)
            .await?
            .request(url, method, body, matches!(api, Api::Graphql))
            .await
    }
}

pub(in crate::source_control) struct Authorized<'a> {
    http: &'a Http,
    host: &'a Host,
    authorization: hyper::header::HeaderValue,
}

impl Authorized<'_> {
    pub(in crate::source_control) async fn rest(&self, path: &str) -> Result<Value, Error> {
        let url = self.host.uri(Api::Rest(path))?;
        Ok(self.request(url, Method::GET, None, false).await?.body)
    }

    pub(in crate::source_control) async fn graphql(
        &self,
        query: &str,
        variables: Value,
    ) -> Result<Response, Error> {
        let url = self.host.uri(Api::Graphql)?;
        let body = serde_json::json!({ "query": query, "variables": variables });
        self.request(url, Method::POST, Some(body), true).await
    }

    async fn request(
        &self,
        url: Uri,
        method: Method,
        body: Option<Value>,
        graphql: bool,
    ) -> Result<Response, Error> {
        self.http
            .send(
                url,
                method,
                self.authorization.clone(),
                body,
                http::MAX_RESPONSE_BYTES,
            )
            .await?
            .checked(self.host, graphql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_endpoints_follow_the_validated_host() {
        let public = Host::parse(" GitHub.COM ").unwrap();
        let cloud = Host::parse("company.ghe.com").unwrap();
        let enterprise = Host::parse("git.company.test:8443").unwrap();
        assert_eq!(
            public.uri(Api::Rest("/user")).unwrap(),
            "https://api.github.com/user"
        );
        assert_eq!(
            cloud.uri(Api::Graphql).unwrap(),
            "https://api.company.ghe.com/graphql"
        );
        assert_eq!(
            enterprise.uri(Api::Rest("/user")).unwrap(),
            "https://git.company.test:8443/api/v3/user",
        );
        assert_eq!(
            enterprise.uri(Api::Graphql).unwrap(),
            "https://git.company.test:8443/api/graphql",
        );
        for invalid in [
            "https://other.test",
            "github.com@other.test",
            "a.test/x",
            "a.test:65536",
        ] {
            assert!(matches!(Host::parse(invalid), Err(Error::InvalidHost)));
        }
    }
}
