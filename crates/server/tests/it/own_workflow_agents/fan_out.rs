//! A definition that splits work into parts: an agent returns them as data, one agent makes each in
//! a worktree of its own, and another merges what they made.

use tern_server_scheduled::workflows::definitions::{compiled, format};

use super::worktrees::Repository;
use super::*;
use crate::common::{git, said};

const WORKFLOW: &str = "split";
const DEFINITION: &str =
    include_str!("../../../../server-scheduled/src/workflows/definitions/split.json");

pub(super) fn template() -> TestResult<Template> {
    let content = serde_json::from_str(DEFINITION)?;
    Ok(compiled(WORKFLOW, 1, format::read(content)?))
}

/// What the agent that splits the work answers, with the parts `titles`.
fn parts(titles: &[&str]) -> String {
    let task = |title: &&str| json!({ "title": title, "instructions": format!("Make {title}.") });
    let tasks: Vec<Value> = titles.iter().map(task).collect();
    let returned = json!({ "verdict": "ready", "tasks": tasks });
    format!("These can be made at the same time.\n\n```json\n{returned:#}\n```")
}

async fn started(repository: &Repository) -> TestResult<String> {
    let agent = model("codex", "gpt-5.4");
    let input = json!({ "project": "p", "brief": "Make it.", "lead": agent, "worker": agent });
    repository.server.run_of(WORKFLOW, input).await
}

/// Makes `file` in the folder and commits it on its branch.
fn commit(folder: &Path, file: &str) -> TestResult {
    std::fs::write(folder.join(file), format!("{file}\n"))?;
    git(folder, &["add", "."])?;
    git(folder, &["commit", "-q", "-m", file])?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_worker_has_its_own_worktree_and_a_restart_goes_on_with_all_of_them() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = started(&repository).await?;
    let (split, _) = repository.turn().await?;
    split.answer(&parts(&["parser", "views", "docs"])).await?;

    // Two agents work at once on this server, whatever the definition lets.
    // Whichever has its worktree first starts first.
    let mut turns = [repository.turn().await?, repository.turn().await?];
    let makes = |turn: &Turn, title: &str| -> TestResult<bool> {
        Ok(prompt(turn)?.contains(&format!("<title>\n{title}\n</title>")))
    };
    if makes(&turns[0].0, "views")? {
        turns.reverse();
    }
    let [(first, parser), (second, views)] = turns;
    assert!(makes(&first, "parser")? && makes(&second, "views")?);
    assert_ne!(parser, views);
    commit(&parser, "parser.rs")?;
    first.answer("The parser is made.").await?;
    let (third, docs) = repository.turn().await?;
    let mut made = repository.worktrees(&run)?;
    made.sort_by(|one, other| one.name.cmp(&other.name));
    let of = |field: fn(&tern_server_scheduled::workflows::workspace::Worktree) -> String| {
        made.iter().map(field).collect::<Vec<_>>()
    };
    let workers = ["worker-1", "worker-2", "worker-3"];
    assert_eq!(of(|made| made.name.clone()), workers);
    let id = &run[..8];
    let branches = workers.map(|worker| format!("tern/{worker}-{id}"));
    assert_eq!(of(|made| made.branch.clone()), branches);
    assert_eq!(made[2].path, docs.to_string_lossy());
    // The step they came from has no agent of its own any more.
    let change = json!({ "runId": run, "changes": [{
        "step": "worker", "expected": model("codex", "gpt-5.4"),
        "modelSelection": model("codex", "gpt-5.5"),
    }] });
    let refused = repository.server.asked("setStepAgents", change).await?;
    assert_eq!(
        refused.err().ok_or("the step was changed")?["reason"],
        "stale"
    );

    let cut = [&second, &third].map(|turn| turn.thread.clone());
    for thread in &cut {
        repository.server.begun(thread).await?;
    }
    let base = repository.server.killed(&repository.root)?;
    repository.server = Server::restarted(&repository.root, &base).await?;
    for _ in 0..2 {
        let (turn, folder) = repository.turn().await?;
        let nth = cut.iter().position(|thread| *thread == turn.thread);
        let nth = nth.ok_or("another thread started")?;
        assert_eq!(folder, [&views, &docs][nth].as_path());
        // One commits what it made, and the other leaves it in its folder.
        match nth {
            0 => std::fs::write(folder.join("views.rs"), "views.rs\n")?,
            _ => commit(&folder, "docs.md")?,
        }
        turn.answer(&format!("Part {} is made.", nth + 2)).await?;
    }

    let (merge, merged) = repository.turn().await?;
    assert_eq!(repository.server.step(&run, "worker-2")?.attempts, 1);
    assert_eq!(repository.worktrees(&run)?.len(), 4);
    let asked = prompt(&merge)?;
    for (nth, (branch, file)) in branches
        .iter()
        .zip(["parser.rs", "views.rs", "docs.md"])
        .enumerate()
    {
        let of = format!(
            "In the worktree worker-{}, on the branch {branch}: +1 −0 lines in 1 file.",
            nth + 1
        );
        assert!(asked.contains(&of), "{asked}");
        assert!(asked.contains(&format!("+{file}")), "{asked}");
    }
    let report = "<reports-3>\nPart 3 is made.\n</reports-3>";
    assert!(asked.contains(report), "{asked}");
    assert_eq!(repository.server.output(&run, "changes")?["files"], 3);
    git(
        &merged,
        &["merge", "-q", "--no-edit", &branches[0], &branches[2]],
    )?;
    assert_eq!(said(&merged, &["status", "-s"])?, "");
    merge.answer("All of it works together.").await?;

    let question = repository.server.question(&run, "decide").await?;
    let read: Vec<_> = question
        .references
        .iter()
        .map(|reference| (reference.step.as_str(), reference.thread.is_some()))
        .collect();
    let threads = ["worker-1", "worker-2", "worker-3", "merge"].map(|step| (step, true));
    assert_eq!(read, threads);
    repository.server.decided(&question, "take", "").await?;
    repository.server.run_is(&run, RunStatus::Completed).await?;
    repository.is_untouched()
}
