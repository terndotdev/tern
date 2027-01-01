use tern_core::{Answer, Asked, Shell, Ticket};
use tern_protocol::ids::{MessageId, ProjectId, ThreadId};
use tern_sidebar::no_project::Refusal;

use super::place::Where;

/// The answer to a question for the No project.
pub type Made = Result<ProjectId, Refusal>;

/// What opens on the server on screen without another word from the user, once the
/// server has it.
pub(super) struct Openings {
    /// A thread the server started for the user that it has not listed yet.
    thread: Option<ThreadId>,
    /// The new thread that waits for the server's No project.
    no_project: Option<NoProject>,
    /// The thread whose work a new thread is starting to carry on, and the first
    /// message of that one, by which its failure to start is known.
    moving_from: Option<(ThreadId, MessageId)>,
}

struct NoProject {
    /// Where the window was as the user asked. Once they have gone elsewhere,
    /// nothing opens over what they went to.
    from: Where,
    /// Whether what the new thread on screen holds comes along.
    carries: bool,
    asked: Asked<Made>,
    /// The project, once the server said which.
    made: Option<ProjectId>,
}

fn lists(shell: &Shell, thread: &ThreadId) -> bool {
    shell.threads.iter().any(|row| &row.id == thread)
}

impl Openings {
    pub(super) fn none() -> Self {
        Self {
            thread: None,
            no_project: None,
            moving_from: None,
        }
    }

    /// Has `thread` open once it is listed, in place of one that waited so far.
    pub(super) fn await_thread(&mut self, thread: ThreadId) {
        self.thread = Some(thread);
    }

    pub(super) fn moves(&mut self, from: ThreadId, first: MessageId) {
        self.moving_from = Some((from, first));
    }

    /// The thread whose work goes on in the one that just started, which is over.
    pub(super) fn end_move(&mut self) -> Option<ThreadId> {
        self.moving_from.take().map(|(from, _)| from)
    }

    /// A move whose new thread failed to start leaves the old one as it was.
    pub(super) fn refuse(&mut self, message: &MessageId) {
        self.moving_from.take_if(|(_, first)| first == message);
    }

    pub(super) fn ask_no_project(&mut self, from: Where, carries: bool) -> Ticket<Made> {
        let (asked, ticket) = Asked::new();
        self.no_project = Some(NoProject {
            from,
            carries,
            asked,
            made: None,
        });
        ticket
    }

    pub(super) fn awaits_no_project(&self) -> bool {
        self.no_project.is_some()
    }

    /// Why the server has no No project, if `answer` says so.
    pub(super) fn take_no_project(&mut self, answer: Answer<Made>) -> Option<Refusal> {
        let waiting = self.no_project.as_mut()?;
        let refusal = match waiting.asked.open(answer)? {
            Ok(Ok(project)) => {
                waiting.made = Some(project);
                return None;
            }
            Ok(Err(refusal)) => refusal,
            Err(reason) => Refusal::Failed(reason),
        };
        self.no_project = None;
        Some(refusal)
    }

    /// The thread that waited and that `shell` lists now.
    pub(super) fn thread_due(&mut self, shell: &Shell) -> Option<ThreadId> {
        self.thread.take_if(|thread| lists(shell, thread))
    }

    /// The project of the new thread that waits for the No project, once the server made that
    /// and `shell` lists it, whichever comes last, and whether that thread carries on what the
    /// new thread on screen holds. `at` is where the window is then.
    pub(super) fn draft_due(&mut self, shell: &Shell, at: &Where) -> Option<(ProjectId, bool)> {
        self.no_project.take_if(|waiting| &waiting.from != at);
        let due = self.no_project.take_if(|waiting| {
            let mut projects = shell.projects.iter();
            projects.any(|project| Some(&project.id) == waiting.made.as_ref())
        })?;
        Some((due.made?, due.carries))
    }
}
