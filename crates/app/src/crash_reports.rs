//! Follows this run of tern for a crash report, and shows the reports of
//! earlier ones (docs/crash-reports.md). `tern-crash-reports` keeps them and
//! `tern-crash-reports-view` draws them. This tells the first where tern keeps
//! its files, what runs and what the window shows.

use std::path::PathBuf;

use gpui_kit::{App, Entity, Global};
use tern_core::dirs;
use tern_crash_reports::{Build, Redactor, Session, SystemReports};

use crate::workspace::Workspace;

/// The run under way.
struct Followed(Session);

impl Global for Followed {}

fn folder() -> Option<PathBuf> {
    Some(dirs::data()?.join("crashes"))
}

fn redactor() -> Redactor {
    Redactor::new(dirs::home().as_deref())
}

/// Starts following this run. Call it before anything that can fail. Without
/// it tern works the same, and only leaves no report if it crashes.
pub fn begin() -> Option<Session> {
    let build = Build {
        version: env!("CARGO_PKG_VERSION"),
        // The bundle scripts name it.
        commit: option_env!("TERN_COMMIT").filter(|commit| !commit.is_empty()),
    };
    match Session::begin(&folder()?, build, &redactor()) {
        Ok(session) => {
            session.watch();
            Some(session)
        }
        Err(error) => {
            eprintln!("tern cannot keep a crash report of this run: {error}");
            None
        }
    }
}

/// Has the window bring up the reports nobody read yet.
pub fn install(session: Option<Session>, cx: &mut App) {
    if let Some(folder) = folder() {
        let system = SystemReports::new(dirs::home().as_deref(), redactor());
        tern_crash_reports_view::install(folder, system, cx);
    }
    if let Some(session) = session {
        cx.set_global(Followed(session));
    }
}

/// Keeps what the report says of the window in step with it.
pub fn follow(workspace: &Entity<Workspace>, cx: &mut App) {
    cx.observe(workspace, |workspace, cx| {
        if let Some(Followed(session)) = cx.try_global::<Followed>() {
            session.show(workspace.read(cx).screen());
        }
    })
    .detach();
}

/// Notes that tern quits as it should.
pub fn end(cx: &App) {
    if let Some(Followed(session)) = cx.try_global::<Followed>() {
        session.end();
    }
}
