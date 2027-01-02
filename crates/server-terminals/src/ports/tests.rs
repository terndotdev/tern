use std::net::Ipv4Addr;

use tokio::net::TcpStream;

use super::probe::{probe_web_url_with_tls, tls_config};
use super::scan::{ServerOwner, parse_lsof_output};
use super::*;

#[tokio::test]
async fn configured_https_preview_is_discovered_after_tls_probe() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // These keys and certificates are generated solely for this test.
    let ca = rustls_pki_types::CertificateDer::from(
        include_bytes!("../../tests/fixtures/preview-test-ca.der").to_vec(),
    );
    let cert = rustls_pki_types::CertificateDer::from(
        include_bytes!("../../tests/fixtures/preview-test-cert.der").to_vec(),
    );
    let key = rustls_pki_types::PrivatePkcs8KeyDer::from(
        include_bytes!("../../tests/fixtures/preview-test-key.der").to_vec(),
    );
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(ca).unwrap();
    let client = Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = tokio_rustls::TlsAcceptor::from(Arc::new(server))
            .accept(stream)
            .await
            .unwrap();
        let mut request = [0; 2048];
        let n = stream.read(&mut request).await.unwrap();
        assert!(String::from_utf8_lossy(&request[..n]).starts_with("GET /preview?x=1 HTTP/1.1"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    let url = format!("https://localhost:{}/preview?x=1", address.port());
    let configured = normalize_configured_urls(std::slice::from_ref(&url));
    let discovery = PortDiscovery::new();
    let snapshot = discovery
        .probe_web_servers_with_tls(&[], &configured, &client)
        .await;
    assert_eq!(snapshot.configured.len(), 1);
    assert_eq!(snapshot.configured.values().next().unwrap().url, url);
    task.await.unwrap();
}

#[tokio::test]
async fn https_probe_rejects_untrusted_certificates() {
    use tokio::net::TcpListener;

    let cert = rustls_pki_types::CertificateDer::from(
        include_bytes!("../../tests/fixtures/preview-test-cert.der").to_vec(),
    );
    let key = rustls_pki_types::PrivatePkcs8KeyDer::from(
        include_bytes!("../../tests/fixtures/preview-test-key.der").to_vec(),
    );
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert], key.into())
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = tokio_rustls::TlsAcceptor::from(Arc::new(server))
            .accept(stream)
            .await;
    });
    let url = format!("https://localhost:{}/", address.port());
    assert!(!probe_web_url_with_tls(&url, tls_config()).await);
    task.await.unwrap();
}

#[tokio::test]
async fn localhost_probe_reaches_an_ipv6_only_listener() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let Ok(listener) = TcpListener::bind("[::1]:0").await else {
        return;
    };
    let port = listener.local_addr().unwrap().port();
    if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .is_ok()
    {
        return;
    }
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let _ = stream.read(&mut request).await.unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    let url = format!("http://localhost:{port}/");
    assert!(probe_web_url_with_tls(&url, tls_config()).await);
    task.await.unwrap();
}

#[test]
fn parses_lsof_output_and_clears_ownership_on_shared_ports() {
    let raw = "p100\ncnode\nn127.0.0.1:5173\np200\ncpython3\nn[::1]:8000\np300\ncother\nn*:8000\n";
    let owners = HashMap::from([
        (
            100,
            ServerOwner {
                terminal: Some(TerminalOwner {
                    thread_id: "t-1".into(),
                    terminal_id: "term-1".into(),
                }),
                agent: None,
            },
        ),
        (
            200,
            ServerOwner {
                terminal: None,
                agent: Some(AgentOwner {
                    thread_id: "t-2".into(),
                }),
            },
        ),
    ]);
    let parsed = parse_lsof_output(raw, &owners);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].port, 5173);
    assert_eq!(
        parsed[0].terminal.as_ref().map(|t| t.thread_id.as_str()),
        Some("t-1")
    );
    assert_eq!(parsed[1].port, 8000);
    assert!(!parsed[1].is_owned());
}

#[tokio::test]
async fn cancelling_subscribe_mid_initial_scan_releases_the_retain_count() {
    let discovery = PortDiscovery::new();
    // Hold the scan lock so the subscribe future parks inside its initial scan.
    let scan_guard = discovery.scan_lock.lock().await;
    let task = tokio::spawn({
        let discovery = discovery.clone();
        async move { discovery.subscribe(Vec::new()).await }
    });
    tokio::time::timeout(crate::testing::WAIT, async {
        while discovery.retain_count.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("subscribe should retain discovery before its initial scan");
    assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 1);

    task.abort();
    assert!(task.await.err().is_some_and(|err| err.is_cancelled()));
    assert_eq!(
        discovery.retain_count.load(Ordering::SeqCst),
        0,
        "a cancelled subscribe must not leave discovery retained"
    );
    assert!(discovery.listeners.lock_unpoisoned().is_empty());
    drop(scan_guard);

    // A completed subscription still owns exactly one count and releases it on drop.
    let subscription = discovery.subscribe(Vec::new()).await;
    assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 1);
    drop(subscription);
    assert_eq!(discovery.retain_count.load(Ordering::SeqCst), 0);
}

#[test]
fn normalizes_configured_urls_and_rejects_remote_hosts() {
    let urls = vec![
        "http://0.0.0.0:3000/app".to_owned(),
        "https://example.com:3000/".to_owned(),
        "ftp://localhost:21".to_owned(),
        "http://127.0.0.1:8080/".to_owned(),
    ];
    assert_eq!(
        normalize_configured_urls(&urls),
        vec![
            "http://localhost:3000/app".to_owned(),
            "http://127.0.0.1:8080/".to_owned(),
        ]
    );
}

#[test]
fn refuses_shared_server_or_shell_process_group_when_stopping() {
    let table = HashMap::from([
        (
            10,
            ProcessTableRow {
                pid: 10,
                ppid: 1,
                pgid: 10,
            },
        ),
        (
            20,
            ProcessTableRow {
                pid: 20,
                ppid: 10,
                pgid: 20,
            },
        ),
        (
            30,
            ProcessTableRow {
                pid: 30,
                ppid: 20,
                pgid: 30,
            },
        ),
        (
            31,
            ProcessTableRow {
                pid: 31,
                ppid: 20,
                pgid: 20,
            },
        ),
    ]);
    assert_eq!(stoppable_process_group(&table, 30, 10, None), Some(30));
    assert_eq!(stoppable_process_group(&table, 31, 10, None), None);
}

#[test]
fn a_terminals_server_stops_with_the_command_it_belongs_to() {
    let table = |rows: &[(u32, u32, &str)]| {
        let mut table = crate::process::ProcessTable::default();
        for &(pid, parent, name) in rows {
            table.command_by_pid.insert(pid, name.to_owned());
            table
                .children_by_parent
                .entry(parent)
                .or_default()
                .push(pid);
        }
        table
    };
    // `npm run dev` in PowerShell, under the server that opened the terminal.
    let rows = table(&[
        (10, 1, "tern-server.exe"),
        (20, 10, "powershell.exe"),
        (30, 20, "node.exe"),
        (31, 30, "cmd.exe"),
        (32, 31, "node.exe"),
    ]);
    let terminal = HashSet::from([20, 30, 31, 32]);
    assert_eq!(terminal_command(&rows, 32, &terminal), Some(30));
    assert_eq!(terminal_command(&rows, 30, &terminal), Some(30));
    assert_eq!(terminal_command(&rows, 20, &terminal), None);
    assert_eq!(terminal_command(&rows, 10, &terminal), None);

    // The bash of Git Bash runs under one that only started it.
    let rows = table(&[
        (20, 10, "bash.exe"),
        (21, 20, "bash.exe"),
        (30, 21, "node.exe"),
    ]);
    let terminal = HashSet::from([20, 21, 30]);
    assert_eq!(terminal_command(&rows, 30, &terminal), Some(30));

    // A script in the shell's own language can be the server itself.
    let rows = table(&[(20, 10, "pwsh.exe"), (30, 20, "pwsh.exe")]);
    let terminal = HashSet::from([20, 30]);
    assert_eq!(terminal_command(&rows, 30, &terminal), Some(30));
}
