//! Own mode's terminals against upstream's: open, attach, observe, write, resize, clear,
//! restart, close, persisted history on reattach, metadata stream, local server port discovery
//! and stopping, and thread settlement/cleanup effects.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<empty scratch dir> \
//!   cargo test -p tern-server --test own_terminals -- --ignored differential --nocapture
//! ```

mod harness;
#[path = "own_terminals/scenario.rs"]
mod scenario;
#[path = "own_terminals/support.rs"]
mod support;

use std::path::PathBuf;

use tern_server::own;

use harness::*;
use support::{pinned_home, prepare_workspace};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let path = format!(
        "{}:/usr/bin:/bin:/usr/sbin:/sbin",
        node.parent().unwrap().display()
    );

    let upstream_root = scratch.join("upstream-workspace");
    let own_root = scratch.join("own-workspace");
    prepare_workspace(&upstream_root);
    prepare_workspace(&own_root);

    pinned_home(&scratch.join("upstream-home"), &path);
    let upstream_base = scratch.join("upstream");
    std::fs::create_dir_all(upstream_base.join("userdata")).unwrap();
    std::fs::write(
        upstream_base.join("userdata/settings.json"),
        replay::settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream_with(&checkout, &node, &scratch, &[("PATH", path.clone())]);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let upstream_summary = scenario::run(
        &upstream_address,
        &upstream_root,
        &node,
        &upstream_base.join("userdata/logs/terminals"),
    )
    .await;
    drop(upstream);

    let own_base = scratch.join("own");
    std::fs::create_dir_all(own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        replay::settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let home = scratch.join("own-home");
    pinned_home(&home, &path);
    let (own, own_address) = start_own_with(&own_base, scratch_tools(&home)).await;
    let tmp = scratch.join("own-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &home)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    own.attach_bridge(command);

    let own_summary = scenario::run(
        &own_address,
        &own_root,
        &node,
        &own_base.join("userdata/logs/terminals"),
    )
    .await;
    own.terminals.shutdown().await;

    assert_eq!(upstream_summary, own_summary);
    assert_eq!(own_summary.open_status, "running");
    assert_eq!(own_summary.missing_cwd_tag, "TerminalCwdNotFoundError");
    assert!(own_summary.attach_saw_write);
    assert!(own_summary.observe_saw_snapshot);
    assert!(own_summary.cleared_event);
    assert_eq!(own_summary.exited_code, Some(7));
    assert_eq!(own_summary.resumed_status, "exited");
    assert_eq!(own_summary.restarted_status, "running");
    assert!(own_summary.restart_saw_write);
    assert!(own_summary.reattach_history_kept);
    assert!(own_summary.close_single_metadata);
    assert!(own_summary.port_discovered_owned);
    assert_eq!(own_summary.stop_missing_tag, "not-found");
    assert!(own_summary.settle_closed_stop_on_settle);
    assert!(own_summary.settle_kept_persistent);
    assert!(own_summary.cleanup_deleted_history);
}
