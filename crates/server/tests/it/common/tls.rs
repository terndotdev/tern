//! TLS on the loopback address, for tests that stand in for a site. Its certificate is the
//! checked-in one for loopback alone, and only a client that is given its root trusts it.

use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio_rustls::TlsAcceptor;

use super::TestResult;

/// The roots a client needs to trust the server, and what accepts its connections there.
pub fn loopback() -> TestResult<(rustls::RootCertStore, TlsAcceptor)> {
    const CA: &[u8] =
        include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-ca.der");
    const CERT: &[u8] =
        include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-cert.der");
    const KEY: &[u8] =
        include_bytes!("../../../../server-terminals/tests/fixtures/preview-test-key.der");
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(CA))?;
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(CERT)],
        PrivatePkcs8KeyDer::from(KEY).into(),
    )?;
    Ok((roots, TlsAcceptor::from(Arc::new(server))))
}
