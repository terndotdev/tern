//! Feed a system player through stdin. No temporary files, shell or
//! notification contents are involved.

use std::io;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;
use tokio::time::timeout;

const PLAYERS: &[(&str, &[&str])] = &[
    ("/usr/bin/pw-play", &["--media-role", "Notification", "-"]),
    (
        "/usr/bin/paplay",
        &["--property=media.role=event", "--latency-msec=40"],
    ),
    ("/usr/bin/aplay", &["-q"]),
];

pub(super) fn play(sound: super::Sound) -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    runtime
        .block_on(play_with(
            PLAYERS,
            super::wave(sound),
            Duration::from_secs(4),
        ))
        .is_ok()
}

async fn play_with(players: &[(&str, &[&str])], wave: &[u8], limit: Duration) -> io::Result<()> {
    for (path, args) in players {
        let mut child = match Command::new(path)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        // Once started, even a failed player may already have made a sound.
        // Never try another one for this alert.
        let result = timeout(limit, async {
            let mut input = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("Missing player stdin"))?;
            input.write_all(wave).await?;
            drop(input);
            if child.wait().await?.success() {
                Ok(())
            } else {
                Err(io::Error::other("Notification player failed"))
            }
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            let _ = child.kill().await;
        }
        return result.map_err(|_| io::ErrorKind::TimedOut)?;
    }
    Err(io::ErrorKind::NotFound.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_missing_player_permits_fallback() {
        let missing = ("/nonexistent/tern-player", &[][..]);
        let success = ("/usr/bin/cat", &[][..]);
        let failed = ("/usr/bin/false", &[][..]);
        // Only stops a test that hangs.
        let limit = Duration::from_secs(60);
        assert_eq!(
            play_with(&[missing], b"clip", limit)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
        play_with(&[missing, success], b"clip", limit)
            .await
            .unwrap();
        assert!(play_with(&[failed, success], b"clip", limit).await.is_err());
    }

    #[tokio::test]
    async fn a_player_that_never_reads_or_exits_times_out() {
        let result = play_with(
            &[("/usr/bin/sleep", &["60"])],
            &vec![0; 256 * 1024],
            Duration::from_millis(100),
        )
        .await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
