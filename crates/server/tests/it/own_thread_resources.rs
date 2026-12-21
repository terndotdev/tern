//! Linux PTY and process sampling through the thread resource subscription.

use std::time::Duration;

use serde_json::{Value, json};
use tern_protocol::thread_resources::{SUBSCRIBE, Sample};

use crate::common::{
    Socket, Streamed, TestResult, call, collect, open, pinned_home, scratch_tools, start_own_with,
    start_stream,
};

#[tokio::test(flavor = "multi_thread")]
async fn thread_resources_follow_a_busy_terminal_until_it_closes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    pinned_home(&home, "/usr/bin:/bin")?;
    let (own, address) = start_own_with(dir.path(), scratch_tools(&home)).await?;
    let mut control = open(&address).await?;
    let mut listener = open(&address).await?;
    let result = async {
        let terminal = json!({"threadId": "thread-with-terminal", "terminalId": "test-terminal"});
        let mut input = terminal.clone();
        input["cwd"] = json!(dir.path());
        let opened = call(&mut control, 1, "terminal.open", &input).await?;
        assert_eq!(opened["_tag"], "Success", "{opened}");
        assert_eq!(opened["value"]["status"], "running", "{opened}");

        start_stream(&mut listener, 1, SUBSCRIBE, &terminal).await?;
        let initial = until(&mut listener, |value| value.dedicated.is_some()).await?;
        assert!(
            initial
                .dedicated
                .is_some_and(|usage| usage.resident_bytes > 0 && usage.cpu_percent.is_none())
        );
        assert!(initial.shared.is_empty());

        write(
            &mut control,
            2,
            &terminal,
            "yes > /dev/null & workload=$!\n",
        )
        .await?;
        let busy = until(&mut listener, |value| {
            value
                .dedicated
                .and_then(|usage| usage.cpu_percent)
                .is_some_and(|cpu| cpu > 10.0)
        })
        .await?;
        write(
            &mut control,
            3,
            &terminal,
            "kill \"$workload\"; wait \"$workload\"\n",
        )
        .await?;
        let idle = until(&mut listener, |value| {
            value
                .dedicated
                .and_then(|usage| usage.cpu_percent)
                .is_some_and(|cpu| cpu < 5.0)
        })
        .await?;
        let closed = call(&mut control, 4, "terminal.close", &terminal).await?;
        assert_eq!(closed["_tag"], "Success", "{closed}");
        assert_eq!(
            until(&mut listener, |value| value.dedicated.is_none()).await?,
            Sample::default()
        );
        eprintln!("terminal resource samples: initial={initial:?} busy={busy:?} idle={idle:?}");
        TestResult::Ok(())
    }
    .await;
    own.terminals.shutdown().await;
    result
}

async fn write(socket: &mut Socket, id: u64, terminal: &Value, data: &str) -> TestResult {
    let mut request = terminal.clone();
    request["data"] = json!(data);
    let exit = call(socket, id, "terminal.write", &request).await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    Ok(())
}

async fn until(socket: &mut Socket, matches: impl Fn(&Sample) -> bool) -> TestResult<Sample> {
    let mut received = Streamed::default();
    let find = |items: &[Value]| {
        items
            .iter()
            .filter_map(|item| serde_json::from_value::<Sample>(item.clone()).ok())
            .find(&matches)
    };
    tokio::time::timeout(
        Duration::from_secs(20),
        collect(
            socket,
            1,
            &mut received,
            |items| find(items).is_some(),
            Duration::from_secs(10),
        ),
    )
    .await??;
    find(&received.items)
        .ok_or_else(|| format!("expected thread resource sample: {received:?}").into())
}
