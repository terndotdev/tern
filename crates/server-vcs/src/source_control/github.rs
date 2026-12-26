//! GitHub's API transport. Credentials and API endpoints come from the same
//! validated forge host. A request does not follow redirects.

mod app_sign_in;
mod credentials;
mod discovery;
mod http;
mod response;
mod star;

use std::sync::Arc;

use hyper::{Method, Uri};
use serde_json::Value;

pub use self::credentials::Credentials;
pub use self::http::{Http, load_roots};
pub use self::response::Response;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Host(String);

impl Host {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        tern_server_wire::github::host_name(raw)
            .map(Self)
            .ok_or(Error::InvalidHost)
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
    #[error("could not save the GitHub App sign-in")]
    SessionSave,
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

#[derive(Clone)]
pub struct Client {
    http: Arc<Http>,
    credentials: Arc<Credentials>,
    app: Option<Arc<app_sign_in::AppSignIn>>,
}

impl Client {
    pub fn new(http: Http, credentials: Credentials) -> Self {
        Self {
            http: Arc::new(http),
            credentials: Arc::new(credentials),
            app: None,
        }
    }

    pub(super) fn with_app(
        mut self,
        settings: std::sync::Arc<tern_server_store::settings::Settings>,
    ) -> Self {
        self.app = std::env::var("TERN_GITHUB_APP_CLIENT_ID")
            .ok()
            .map(|id| id.trim().to_owned())
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
            })
            .map(|id| Arc::new(app_sign_in::AppSignIn::new(id, settings)));
        self
    }

    async fn token(&self, host: &Host) -> Result<credentials::Token, Error> {
        self.credentials
            .token(host, async || match &self.app {
                Some(app) if host.as_str() == "github.com" => app.token(&self.http, host).await,
                _ => Ok(None),
            })
            .await
    }

    pub(in crate::source_control) async fn has_cli_credential(&self, host: &Host) -> bool {
        self.token(host).await.is_ok()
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

    /// A GET for what is no longer the copy with the entity tag `known`, or `None` while it is.
    /// GitHub does not count such a `304` against the rate limit.
    pub(super) async fn get_if_changed(
        &self,
        host: &Host,
        path: &str,
        known: Option<&str>,
    ) -> Result<Option<Response>, Error> {
        let url = host.uri(Api::Rest(path))?;
        let known = known
            .map(hyper::header::HeaderValue::from_str)
            .transpose()
            .map_err(|_| Error::InvalidRequest)?;
        let authorized = self.authorize(host).await?;
        let response = authorized
            .http
            .get_if_changed(url, authorized.authorization.clone(), known)
            .await?;
        if response.status == hyper::StatusCode::NOT_MODIFIED {
            return Ok(None);
        }
        response.checked(host, false).map(Some)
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
        let token = self.token(host).await?;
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

    pub(super) async fn write_issue(
        &self,
        path: &str,
        method: Method,
        body: Value,
    ) -> Result<Response, Error> {
        let url = self.host.uri(Api::Rest(path))?;
        self.request(url, method, Some(body), false).await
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
