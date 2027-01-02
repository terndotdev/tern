//! A program that stays in a simulator and switches its keyboard at once.
//!
//! Each program started in a simulator takes a few tenths of a second before it does
//! anything, and a switch takes two or three. So tern-server keeps one there. iOS has
//! none that takes requests, and tern ships none: the source, `helper.c`, is compiled
//! with the Xcode of the simulator's Mac, this one or one over SSH, as its first
//! simulator is used. `helper.sh` keeps the program in a folder of the user's alone.
//!
//! A program it cannot compile or start, or that stops answering, leaves the switch to
//! the slower way, and the log says why. It ends with its input, which closes however
//! tern-server or the SSH connection ends, with the simulator, and after ten minutes
//! nobody used it.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::digest::{SHA256, digest};
use futures_util::FutureExt as _;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, OwnedMutexGuard, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::{Instant, timeout};

use super::{Keyboards, Simulator, speaks, whole_name};
use crate::host::HostResult;
use crate::hub::{HubCommands, ProcessLimits};

const SOURCE: &str = include_str!("helper.c");
const PREPARE: &str = include_str!("helper.sh");
/// How `helper.sh` ends when it has nothing compiled.
const NOT_COMPILED: i32 = 3;
/// A compile takes half a second, and more on a Mac that is busy starting a simulator.
const COMPILING: Duration = Duration::from_secs(60);
/// How long a program may take to come up, for the same reason.
const STARTING: Duration = Duration::from_secs(20);
/// How long a switch waits for a program that is coming up. The other way takes about as
/// long then.
const WAITING: Duration = Duration::from_secs(2);
/// An answer takes about two tenths of a second, and half a second right after the simulator
/// started.
const ANSWERING: Duration = Duration::from_secs(1);
/// How long a simulator is left to the other way after its program failed. It doubles with
/// each failure in a row, up to the longest: what passes, as a simulator that is starting or a
/// Mac out of reach, costs little, and what stays does not slow down each switch.
const PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(10 * 60);

/// The programs on one Mac, one for each simulator.
pub(crate) struct LanguageHelpers {
    /// Where that Mac keeps the program.
    folder: String,
    /// Whether it cannot be compiled there. It is not tried again until the next start of
    /// tern-server, as what is missing, such as a license to agree to, stays missing.
    impossible: Mutex<bool>,
    simulators: Mutex<HashMap<String, Arc<Mutex<Slot>>>>,
}

/// What a simulator has of the program.
#[derive(Default)]
struct Slot {
    state: State,
    /// How often the program failed to start or to switch since it last switched.
    failed: u32,
    /// When it may be started again after that.
    paused_until: Option<Instant>,
}

impl Slot {
    /// Takes what came of a start that has ended.
    fn started(&mut self, result: Result<Started, JoinError>) {
        match result.unwrap_or_else(|_| Err(Instant::now())) {
            Ok(helper) => self.state = State::Ready(Box::new(helper)),
            Err(at) => self.failed(at),
        }
    }

    fn failed(&mut self, at: Instant) {
        let pause = PAUSE.saturating_mul(2u32.saturating_pow(self.failed));
        self.failed = self.failed.saturating_add(1);
        self.paused_until = Some(at + pause.min(LONGEST_PAUSE));
        self.state = State::Off;
    }
}

#[derive(Default)]
enum State {
    #[default]
    Off,
    Starting(Starting),
    Ready(Box<Helper>),
}

/// What a start does. A switch waits for a program that only has to come up.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Looking,
    Compiling,
    ComingUp,
}

/// The program, or when it failed, which can be long before anyone asks.
type Started = Result<Helper, Instant>;

struct Starting {
    task: JoinHandle<Started>,
    step: watch::Receiver<Step>,
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LanguageHelpers {
    /// Programs kept in `folder` of the Mac, which a command there finds.
    pub fn new(folder: String) -> Arc<Self> {
        Arc::new(Self {
            folder,
            impossible: Mutex::default(),
            simulators: Mutex::default(),
        })
    }

    /// Starts the program of the simulator `udid` without waiting for it, so it is up by
    /// the time the user types there.
    pub async fn prepare(self: &Arc<Self>, commands: &Arc<dyn HubCommands>, udid: &str) {
        let slot = self.slot(udid).await;
        // One that is in use needs no start.
        if let Ok(mut slot) = slot.try_lock() {
            self.start(&mut slot, commands, udid);
        }
    }

    /// Ends every program.
    pub async fn stop(&self) {
        // One in use ends as soon as its switch is done.
        self.simulators.lock().await.clear();
    }

    async fn slot(&self, udid: &str) -> Arc<Mutex<Slot>> {
        let mut simulators = self.simulators.lock().await;
        simulators.entry(udid.to_owned()).or_default().clone()
    }

    fn start(self: &Arc<Self>, slot: &mut Slot, commands: &Arc<dyn HubCommands>, udid: &str) {
        // Nobody may have switched since the program started, and it can have ended.
        if let State::Starting(starting) = &mut slot.state
            && let Some(result) = (&mut starting.task).now_or_never()
        {
            slot.started(result);
        }
        let gone = match &mut slot.state {
            State::Off => true,
            State::Starting(_) => false,
            State::Ready(helper) => !helper.alive(),
        };
        if !gone
            || slot
                .paused_until
                .is_some_and(|until| Instant::now() < until)
        {
            return;
        }
        let (step, steps) = watch::channel(Step::Looking);
        let (helpers, commands, udid) = (self.clone(), commands.clone(), udid.to_owned());
        slot.state = State::Starting(Starting {
            task: tokio::spawn(async move {
                let helper = helpers.bring_up(&*commands, &udid, step).await;
                helper.ok_or_else(Instant::now)
            }),
            step: steps,
        });
    }

    async fn bring_up(
        &self,
        commands: &dyn HubCommands,
        udid: &str,
        step: watch::Sender<Step>,
    ) -> Option<Helper> {
        let program = self.program(commands, &step).await?;
        step.send_replace(Step::ComingUp);
        let started = commands
            .open("xcrun", &["simctl", "spawn", udid, &program])
            .and_then(Helper::new);
        let answer = async {
            let mut helper = started?;
            match timeout(STARTING, helper.line()).await?? {
                line if line == "ready" => Ok(helper),
                line => Err(io::Error::other(format!("it said {line:?}"))),
            }
        };
        answer
            .await
            .inspect_err(|error| {
                tracing::info!(%error, "the simulator's language helper did not start");
            })
            .ok()
    }

    /// The program's file on the Mac, compiled first when it has none. Its folder, owner and
    /// rights are looked at each time.
    async fn program(
        &self,
        commands: &dyn HubCommands,
        step: &watch::Sender<Step>,
    ) -> Option<String> {
        let mut impossible = match self.impossible.try_lock() {
            Ok(impossible) => impossible,
            // Another simulator's start can be compiling it.
            Err(_) => {
                step.send_replace(Step::Compiling);
                self.impossible.lock().await
            }
        };
        if *impossible {
            return None;
        }
        let hash: String = digest(&SHA256, SOURCE.as_bytes()).as_ref()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let prepare = |what: &'static str| {
            let limits = ProcessLimits {
                timeout: COMPILING,
                max_output_bytes: 64 * 1024,
            };
            let args = ["-c", PREPARE, "sh", &self.folder, &hash, what];
            async move {
                let run = commands.run_with_input("sh", &args, SOURCE.as_bytes(), limits);
                run.await
            }
        };
        let mut output = prepare("look").await;
        if matches!(&output, Ok(output) if output.code == NOT_COMPILED) {
            step.send_replace(Step::Compiling);
            output = prepare("build").await;
        }
        let why = match output {
            Ok(output) if output.code == 0 => return Some(output.stdout.trim().to_owned()),
            // ssh's own failure: the Mac could not be reached, which passes.
            Ok(output) if output.code == 255 => return None,
            Ok(output) => output.stderr.trim().to_owned(),
            // This says nothing of the compiler either: a busy Mac can take too long.
            Err(error) => {
                tracing::info!(%error, "the simulators' language helper was not prepared");
                return None;
            }
        };
        *impossible = true;
        tracing::info!(
            %why,
            "the simulators' language helper cannot be compiled, so switching the keyboard language takes longer"
        );
        None
    }

    /// The program of the simulator `udid`, when it is up or about to be.
    async fn ready(self: &Arc<Self>, commands: &Arc<dyn HubCommands>, udid: &str) -> Option<InUse> {
        let mut slot = self.slot(udid).await.lock_owned().await;
        self.start(&mut slot, commands, udid);
        if let State::Starting(starting) = &mut slot.state {
            let started = async {
                // A start that ended has no step left, and its result is there.
                let step = starting.step.wait_for(|step| *step != Step::Looking).await;
                if step.is_ok_and(|step| *step == Step::Compiling) && !starting.task.is_finished() {
                    return None;
                }
                Some((&mut starting.task).await)
            };
            let result = timeout(WAITING, started).await.ok().flatten()?;
            slot.started(result);
        }
        matches!(slot.state, State::Ready(_)).then_some(InUse(slot))
    }
}

/// A program while a switch uses it. It is put away, and so ends, unless the switch
/// [keeps](Self::keep) it: an answer that came late would be taken for the next one's.
struct InUse(OwnedMutexGuard<Slot>);

impl InUse {
    async fn switch(
        mut self,
        simulator: &Simulator<'_>,
        language: &str,
        known: &mut Keyboards,
    ) -> io::Result<()> {
        let State::Ready(mut helper) = std::mem::take(&mut self.0.state) else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        if let Err(error) = helper.switch(simulator, language, known).await {
            self.0.failed(Instant::now());
            return Err(error);
        }
        *self.0 = Slot {
            state: State::Ready(helper),
            ..Slot::default()
        };
        Ok(())
    }
}

/// The program in one simulator.
struct Helper {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

/// What iOS says of its keyboards.
#[derive(Default)]
struct Look {
    /// The folder of the simulator's iOS.
    root: Option<String>,
    last: Option<String>,
    /// The keyboards used so far, with their layouts.
    used: Vec<String>,
    listed: Vec<String>,
}

impl Helper {
    fn new(mut child: Child) -> io::Result<Self> {
        let missing = || io::Error::other("it has no input or output");
        Ok(Self {
            input: child.stdin.take().ok_or_else(missing)?,
            output: BufReader::new(child.stdout.take().ok_or_else(missing)?).lines(),
            child,
        })
    }

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// As [`Simulator::set_keyboard_language`], by this program.
    async fn switch(
        &mut self,
        simulator: &Simulator<'_>,
        language: &str,
        known: &mut Keyboards,
    ) -> io::Result<()> {
        let look = timeout(ANSWERING, self.look()).await??;
        known.listed = look.listed;
        for keyboard in &mut known.listed {
            let same = |used: &&str| used.split('@').next() == Some(keyboard.as_str());
            if let Some(whole) = whole_name(look.used.iter().map(String::as_str).filter(same)) {
                *keyboard = whole.to_owned();
            }
        }
        if !look.last.is_some_and(|last| speaks(&last, language))
            && let Some(keyboard) = known.listed.iter_mut().find(|it| speaks(it, language))
        {
            if !keyboard.contains("hw=") {
                let whole = simulator.with_layouts(keyboard, look.root.as_deref());
                *keyboard = whole.await.map_err(|_| io::Error::other("no layout"))?;
            }
            // Until the answer it can be in between. The other way would take the language
            // for the one in use, and not switch.
            known.language = None;
            let request = format!("set {keyboard}");
            let answer = timeout(ANSWERING, async {
                self.ask(&request).await?;
                self.line().await
            });
            if answer.await?? != "done" {
                return Err(io::Error::other("it could not switch"));
            }
        }
        known.language = Some(language.to_owned());
        Ok(())
    }

    async fn look(&mut self) -> io::Result<Look> {
        self.ask("look").await?;
        let mut look = Look::default();
        loop {
            let line = self.line().await?;
            match line.split_once(' ') {
                Some(("root", root)) => look.root = Some(root.to_owned()),
                Some(("last", last)) => look.last = Some(last.to_owned()),
                Some(("used", used)) => look.used.push(used.to_owned()),
                Some(("keyboard", keyboard)) => look.listed.push(keyboard.to_owned()),
                None if line == "end" => return Ok(look),
                _ => return Err(io::Error::other(format!("it said {line:?}"))),
            }
        }
    }

    async fn ask(&mut self, request: &str) -> io::Result<()> {
        self.input
            .write_all(format!("{request}\n").as_bytes())
            .await
    }

    async fn line(&mut self) -> io::Result<String> {
        let line = self.output.next_line().await?;
        line.ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }
}

impl Simulator<'_> {
    /// Has iOS type in `language`, by the program in the simulator when there is one.
    /// `commands` are the ones this simulator has, for a program that outlives the call.
    pub async fn switch_keyboard_language(
        &self,
        helpers: &Arc<LanguageHelpers>,
        commands: &Arc<dyn HubCommands>,
        language: &str,
        known: &mut Keyboards,
    ) -> HostResult<()> {
        if let Some(helper) = helpers.ready(commands, self.udid).await {
            match helper.switch(self, language, known).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    tracing::info!(%error, "the simulator's language helper stopped answering");
                }
            }
        }
        self.set_keyboard_language(language, known).await
    }
}

// Not on Windows: these run `helper.sh`, and only a Mac runs simulators.
#[cfg(unix)]
#[cfg(test)]
mod tests;
