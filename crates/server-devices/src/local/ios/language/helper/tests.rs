use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::local::ios::Helpers;
use crate::local::ios::tests::Fixture;

/// Compiles what stands in for the program, and runs it in a simulator. The other ways to
/// reach one note `slow`, as the slower way of a switch uses them.
const XCRUN: &str = r#"#!/bin/sh
case "$*" in
  "--sdk iphonesimulator clang "*)
    echo compile >> "$FAKE_LOG"
    while [ -e "$FAKE_LOG.wait" ]; do sleep 0.02; done
    if [ -e "$FAKE_LOG.broken" ]; then echo 'agree to the license first' >&2; exit 69; fi
    for last; do :; done
    /bin/cat > /dev/null
    printf '%s\n' "$FAKE_HELPER" > "$last";;
  "simctl spawn "*"/language-helper-"*)
    if [ -e "$FAKE_LOG.booting" ]; then echo booting >> "$FAKE_LOG"; exit 1; fi
    exec "$4";;
  "simctl spawn "*" read com.apple.keyboard.preferences") echo slow >> "$FAKE_LOG"; printf 'KeyboardLastUsed = "en_US@sw=QWERTY;hw=Automatic";\n';;
  "simctl spawn "*" read -g "*) printf '(\n    "ko_KR@sw=Korean;hw=Automatic"\n)\n';;
  "simctl notify_get_state "*) echo 1;;
esac
"#;

/// The program itself: it notes its process and what it is asked to set.
const HELPER: &str = r#"#!/bin/sh
echo $$ > "$FAKE_LOG.process"
last=en_US
echo ready
while read -r what keyboard; do
  case $what in
    look) printf 'root /root\nlast %s@sw=x;hw=Automatic\nused ko_KR@sw=Korean10Key;hw=Automatic\nkeyboard en_US@sw=QWERTY;hw=Automatic\nkeyboard ko_KR\nend\n' "$last";;
    set)
      echo "set $keyboard" >> "$FAKE_LOG"
      if [ -e "$FAKE_LOG.dies" ]; then exit 1; fi
      last=${keyboard%%@*}
      echo done;;
  esac
done"#;

const KOREAN: &str = "set ko_KR@sw=Korean10Key;hw=Automatic";

struct Mac {
    fixture: Fixture,
    commands: Arc<dyn HubCommands>,
    languages: Arc<LanguageHelpers>,
    known: Keyboards,
}

impl Mac {
    fn new() -> Self {
        let mut fixture = Fixture::new().unwrap();
        fixture.tool("xcrun", XCRUN).unwrap();
        let bin = fixture.processes.env[std::ffi::OsStr::new("PATH")].clone();
        let path = format!("{}:/usr/bin:/bin", bin.to_string_lossy());
        fixture.processes.env.insert("PATH".into(), path.into());
        let helper = HELPER.into();
        fixture.processes.env.insert("FAKE_HELPER".into(), helper);
        Self {
            commands: Arc::new(fixture.processes.clone()),
            languages: LanguageHelpers::new(
                fixture.base().join("a b/language").display().to_string(),
            ),
            fixture,
            known: Keyboards::default(),
        }
    }

    /// Something the stand-ins look for, such as `broken`.
    fn flag(&self, name: &str) -> PathBuf {
        self.fixture.base().join(format!("log.{name}"))
    }

    async fn switch(&mut self, language: &str) {
        let helpers = Helpers::default();
        let simulator = Simulator::new(&*self.commands, "node", &helpers, "SIM-1");
        simulator
            .switch_keyboard_language(&self.languages, &self.commands, language, &mut self.known)
            .await
            .unwrap();
    }

    /// Starts the program, and waits for what comes of it.
    async fn prepare(&self) {
        self.languages.prepare(&self.commands, "SIM-1").await;
        let slot = self.languages.slot("SIM-1").await;
        loop {
            match &slot.lock().await.state {
                State::Starting(starting) if !starting.task.is_finished() => {}
                _ => return,
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Lets the pause after a failure pass.
    async fn pass_pause(&self) {
        let slot = self.languages.slot("SIM-1").await;
        let paused_until = slot.lock().await.paused_until.take();
        assert!(paused_until.is_some_and(|until| until > Instant::now()));
    }

    fn process(&self) -> String {
        std::fs::read_to_string(self.flag("process")).unwrap()
    }

    /// Waits for the program to end.
    async fn ended(&self) {
        let process = self.process();
        let running = || {
            let signal = std::process::Command::new("/bin/kill")
                .args(["-0", process.trim()])
                .output();
            signal.unwrap().status.success()
        };
        let ended = async {
            while running() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(Duration::from_secs(60), ended).await.unwrap();
    }

    fn program(&self) -> PathBuf {
        let folder = self.fixture.base().join("a b/language");
        let mut files = std::fs::read_dir(folder).unwrap();
        let file = files.next().unwrap().unwrap().path();
        assert!(files.next().is_none());
        file
    }
}

#[tokio::test]
async fn a_switch_goes_to_the_program_that_stays_in_the_simulator() {
    let mut mac = Mac::new();
    mac.prepare().await;
    for language in ["ko", "ko", "en", "fr", "ko"] {
        mac.switch(language).await;
    }
    // Compiled once. The language in use and one without a keyboard ask for nothing.
    let english = "set en_US@sw=QWERTY;hw=Automatic";
    assert_eq!(mac.fixture.log(), ["compile", KOREAN, english, KOREAN]);
    mac.languages.stop().await;
    mac.ended().await;
}

#[tokio::test]
async fn a_switch_does_not_wait_for_a_compile() {
    let mut mac = Mac::new();
    std::fs::write(mac.flag("wait"), "").unwrap();
    mac.switch("ko").await;
    assert!(mac.fixture.log().contains(&"slow".to_owned()));
    std::fs::remove_file(mac.flag("wait")).unwrap();
    mac.prepare().await;
    mac.switch("ko").await;
    let mut log = mac.fixture.log();
    assert_eq!(log.pop().as_deref(), Some(KOREAN));
    // The two ran side by side.
    log.sort();
    assert_eq!(log, ["compile", "slow"]);
}

#[tokio::test]
async fn a_compile_that_fails_is_not_tried_again() {
    let mut mac = Mac::new();
    std::fs::write(mac.flag("broken"), "").unwrap();
    mac.prepare().await;
    mac.switch("ko").await;
    std::fs::remove_file(mac.flag("broken")).unwrap();
    mac.prepare().await;
    mac.switch("ko").await;
    assert_eq!(mac.fixture.log(), ["compile", "slow", "slow"]);
}

#[tokio::test]
async fn a_program_that_dies_leaves_the_switch_to_the_other_way_and_comes_back() {
    let mut mac = Mac::new();
    mac.prepare().await;
    std::fs::write(mac.flag("dies"), "").unwrap();
    mac.switch("ko").await;
    // It knew the keyboards already, so the other way only writes and switches.
    assert_eq!(mac.fixture.log(), ["compile", KOREAN]);
    assert_eq!(mac.known.language.as_deref(), Some("ko"));
    std::fs::remove_file(mac.flag("dies")).unwrap();
    mac.pass_pause().await;
    mac.switch("ko").await;
    assert_eq!(mac.fixture.log(), ["compile", KOREAN, KOREAN]);
}

/// As after ten minutes of only looking at the simulator, or after it restarted.
#[tokio::test]
async fn a_program_that_ended_before_the_first_switch_is_started_again() {
    let mut mac = Mac::new();
    mac.prepare().await;
    let first = mac.process();
    let kill = std::process::Command::new("/bin/kill")
        .arg(first.trim())
        .status();
    assert!(kill.unwrap().success());
    // The system keeps what ended until tern-server takes note of it, as the next use does.
    while mac.process() == first {
        mac.prepare().await;
    }
    mac.switch("ko").await;
    assert_eq!(mac.fixture.log(), ["compile", KOREAN]);
}

#[tokio::test]
async fn a_simulator_that_was_still_starting_gets_its_program_later() {
    let mut mac = Mac::new();
    std::fs::write(mac.flag("booting"), "").unwrap();
    for _ in 0..6 {
        mac.prepare().await;
        // Takes what came of it, and is too early for another start.
        mac.prepare().await;
        mac.pass_pause().await;
    }
    std::fs::remove_file(mac.flag("booting")).unwrap();
    mac.switch("ko").await;
    let mut log = mac.fixture.log();
    assert_eq!(log.pop().as_deref(), Some(KOREAN));
    assert_eq!(log.remove(0), "compile");
    assert_eq!(log, ["booting"; 6]);
    // A switch that worked starts the count anew.
    let slot = mac.languages.slot("SIM-1").await;
    assert_eq!(slot.lock().await.failed, 0);
}

/// Whoever can write to the folder or the file could have tern run anything.
#[tokio::test]
async fn only_a_file_of_the_users_own_is_run() {
    let mac = Mac::new();
    mac.prepare().await;
    let program = mac.program();
    let permissions = |mode| std::fs::Permissions::from_mode(mode);
    let compiles = || {
        let log = mac.fixture.log();
        log.iter().filter(|line| *line == "compile").count()
    };
    let again = async || {
        mac.languages.stop().await;
        mac.prepare().await;
    };
    again().await;
    assert_eq!(compiles(), 1);

    std::fs::set_permissions(&program, permissions(0o720)).unwrap();
    again().await;
    assert_eq!(compiles(), 2);

    let elsewhere = mac.fixture.base().join("elsewhere");
    std::fs::rename(&program, &elsewhere).unwrap();
    symlink(&elsewhere, &program).unwrap();
    again().await;
    assert_eq!(compiles(), 3);
    assert!(std::fs::symlink_metadata(&program).unwrap().is_file());

    // One of another source goes as this one is compiled.
    let old = program.with_file_name("language-helper-old");
    std::fs::rename(&program, old).unwrap();
    again().await;
    assert_eq!(compiles(), 4);
    assert_eq!(mac.program(), program);

    std::fs::set_permissions(program.parent().unwrap(), permissions(0o770)).unwrap();
    again().await;
    assert_eq!(compiles(), 4);
    let slot = mac.languages.slot("SIM-1").await;
    let mut slot = slot.lock().await;
    let State::Starting(starting) = &mut slot.state else {
        panic!("it was started before");
    };
    assert!((&mut starting.task).await.unwrap().is_err());
}

/// The source as this Mac runs it, without asking it anything about this Mac's keyboards.
// Not on Linux, Windows: what it includes comes with macOS and iOS alone.
#[cfg(target_os = "macos")]
#[test]
fn the_program_ignores_what_it_does_not_know_and_ends_with_its_input() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("helper");
    let mut compile = Command::new("/usr/bin/clang")
        .args(["-x", "c", "-", "-Wall", "-Wextra", "-Werror"])
        .args(["-framework", "CoreFoundation", "-o"])
        .arg(&program)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut source = compile.stdin.take().unwrap();
    source.write_all(SOURCE.as_bytes()).unwrap();
    drop(source);
    assert!(compile.wait().unwrap().success());

    let mut helper = Command::new(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let long = format!(
        "set {}\nset \x01\nset\nlook at this\n\n\0\n",
        "a".repeat(600)
    );
    input.write_all(long.as_bytes()).unwrap();
    drop(input);
    let output = helper.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ready\n");
}
