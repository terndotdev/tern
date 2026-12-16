//! Own mode's terminals: open, attach, observe, write, resize, clear, restart, close, history
//! kept on reattach, the metadata stream, a local server's port found and stopped, and what a
//! thread's settlement and deletion do to its terminals.
//!
//! The scenario's local server runs on Node (`TERN_NODE`, or `node` on `PATH`):
//!
//! ```sh
//! cargo test -p tern-server --test terminals -- --ignored
//! ```

mod common;
#[path = "terminals/scenario.rs"]
mod scenario;
#[path = "terminals/support.rs"]
mod support;

use common::*;
use support::prepare_workspace;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Node; see the file's comment"]
async fn terminals() {
    let node = node().unwrap();
    let (_scratch, scratch) = scratch().unwrap();
    let path = format!(
        "{}:/usr/bin:/bin:/usr/sbin:/sbin",
        node.parent().unwrap().display()
    );
    let root = scratch.join("workspace");
    prepare_workspace(&root).unwrap();
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    let home = scratch.join("home");
    pinned_home(&home, &path).unwrap();
    let (own, address) = start_own_with(&base, scratch_tools(&home)).await;

    let summary = scenario::run(
        &address,
        &root,
        &node,
        &base.join("userdata/logs/terminals"),
    )
    .await;
    own.terminals.shutdown().await;
    let summary = summary.unwrap();

    assert_eq!(summary.open_status, "running");
    assert_eq!(summary.missing_cwd_tag, "TerminalCwdNotFoundError");
    assert!(summary.attach_saw_write);
    assert!(summary.observe_saw_snapshot);
    assert!(summary.cleared_event);
    assert_eq!(summary.exited_code, Some(7));
    assert_eq!(summary.resumed_status, "exited");
    assert_eq!(summary.restarted_status, "running");
    assert!(summary.restart_saw_write);
    assert!(summary.reattach_history_kept);
    assert!(summary.close_single_metadata);
    assert!(summary.port_discovered_owned);
    assert_eq!(summary.stop_missing_tag, "not-found");
    assert!(summary.settle_closed_stop_on_settle);
    assert!(summary.settle_kept_persistent);
    assert!(summary.cleanup_deleted_history);
}
