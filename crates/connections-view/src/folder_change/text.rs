//! What the dialogs that change a project's folder say, in English and Korean.

use gpui_kit::App;
use tern_protocol::project::{FolderChange, FolderRefusal, MemoryLeft};

pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub struct Text {
    /// The folder is not there, by its path.
    pub missing: fn(&str) -> String,
    pub heading: &'static str,
    /// What to do, by the project's title and its folder.
    pub help: fn(&str, &str) -> String,
    /// Opens the system's picker.
    pub choose: &'static str,
    /// Changes to the picked folder.
    pub change: &'static str,
    pub close: &'static str,
    pub changed: fn(&str) -> String,
    pub changed_partly: &'static str,
    /// What did not come along.
    pub left: fn(&FolderChange) -> String,
    pub not_changed: &'static str,
    pub refused: fn(&FolderRefusal) -> String,
    pub failed: fn(&str) -> String,
    pub old_server: &'static str,
    pub other_repository_title: &'static str,
    /// By the folder, and whether it is in a repository at all.
    pub other_repository: fn(&str, bool) -> String,
}

/// The lines about what did not come along, under what `worktrees` and `memory` say of them.
fn left(change: &FolderChange, worktrees: &str, memory: impl Fn(&MemoryLeft) -> String) -> String {
    let mut parts = Vec::new();
    if !change.broken_worktrees.is_empty() {
        let listed = change.broken_worktrees.iter().map(|worktree| {
            let path = &worktree.path;
            match &worktree.reason {
                Some(reason) => format!("{path}\n{reason}"),
                None => path.clone(),
            }
        });
        let listed: Vec<String> = listed.collect();
        parts.push(format!("{worktrees}\n\n{}", listed.join("\n\n")));
    }
    parts.extend(change.memories_left.iter().map(memory));
    parts.join("\n\n")
}

static EN: Text = Text {
    missing: |folder| {
        format!("The project's folder is not at {folder}.\nIf you moved it, pick where it is now.")
    },
    heading: "Change folder",
    help: |title, folder| {
        format!(
            "Pick where the folder of '{title}' is now. tern moves no files, so move the folder \
             first.\n\nCurrent folder: {folder}"
        )
    },
    choose: "Choose Folder…",
    change: "Change",
    close: "Close",
    changed: |title| format!("Changed the folder of '{title}'."),
    changed_partly: "Folder changed. Some things need a look.",
    left: |change| {
        left(
            change,
            "Git does not find these worktrees from the new folder:",
            |memory| match &memory.error {
                Some(error) => format!(
                    "Claude's memory was not copied: {error}\n\nIt is still at {}. The new \
                     folder's goes to {}.",
                    memory.from, memory.to
                ),
                None => format!(
                    "The new folder has a memory of Claude's already, so tern left both as they \
                     are.\n\nOld: {}\nNew: {}",
                    memory.from, memory.to
                ),
            },
        )
    },
    not_changed: "Folder not changed",
    refused: |refusal| match refusal {
        FolderRefusal::NotFound { path } => {
            format!("There is no folder at {path}. Move the project's folder first, then pick it.")
        }
        FolderRefusal::NotFolder { path } => format!("{path} is not a folder. Pick a folder."),
        FolderRefusal::HoldsWorktrees { path } => {
            format!("{path} only holds a repository's worktrees. Pick one of them instead.")
        }
        FolderRefusal::Taken { project } => format!(
            "The project '{project}' has this folder. Pick another one, or remove that project \
             first."
        ),
        FolderRefusal::ThreadRunning { thread } => format!(
            "The thread '{thread}' is running. Wait until it is done or stop it, then try again."
        ),
        FolderRefusal::StepRunning { run } => format!(
            "The workflow '{run}' is running a step. Wait until it is done or pause the workflow, \
             then try again."
        ),
        FolderRefusal::TerminalOpen { thread } => match thread {
            Some(thread) => format!(
                "A terminal of the thread '{thread}' is open in the old folder. Close it, then \
                 try again."
            ),
            None => "A terminal is open in the old folder. Close it, then try again.".to_owned(),
        },
        FolderRefusal::OtherRepository { .. } | FolderRefusal::Unknown => {
            "The server refused this folder. Update tern to see why.".to_owned()
        }
    },
    failed: |error| format!("The folder could not be changed: {error}"),
    old_server: "This server cannot change a project's folder. Update the server, then try again.",
    other_repository_title: "Use this folder?",
    other_repository: |folder, is_repository| {
        let what = if is_repository {
            "is of another Git repository than the project's"
        } else {
            "is in no Git repository, but the project's was"
        };
        format!(
            "{folder} {what}. The threads go on in it, but the changes they made before and \
             Claude's memory stay with the old folder."
        )
    },
};

static KO: Text = Text {
    missing: |folder| {
        format!("프로젝트 폴더가 없어요: {folder}\n폴더를 옮겼다면 새 위치를 선택해 주세요.")
    },
    heading: "폴더 변경",
    help: |title, folder| {
        format!(
            "'{title}' 프로젝트의 폴더가 지금 있는 위치를 선택해 주세요.\n\
             tern은 파일을 옮기지 않으니 폴더를 먼저 옮겨 주세요.\n\n현재 폴더: {folder}"
        )
    },
    choose: "폴더 선택…",
    change: "변경",
    close: "닫기",
    changed: |title| format!("'{title}' 프로젝트의 폴더를 변경했어요."),
    changed_partly: "폴더를 변경했어요. 확인할 내용이 있어요.",
    left: |change| {
        left(
            change,
            "새 폴더에서 Git이 찾지 못하는 워크트리예요.",
            |memory| match &memory.error {
                Some(error) => format!(
                    "Claude의 메모리를 복사하지 못했어요: {error}\n\n\
                     그대로 있는 메모리: {}\n새 폴더의 메모리 위치: {}",
                    memory.from, memory.to
                ),
                None => format!(
                    "새 폴더에 Claude의 메모리가 이미 있어서 둘 다 그대로 뒀어요.\n\n이전: {}\n현재: {}",
                    memory.from, memory.to
                ),
            },
        )
    },
    not_changed: "폴더를 변경하지 않았어요",
    refused: |refusal| match refusal {
        FolderRefusal::NotFound { path } => {
            format!("폴더가 없어요: {path}\n프로젝트 폴더를 먼저 옮긴 다음 선택해 주세요.")
        }
        FolderRefusal::NotFolder { path } => {
            format!("폴더가 아니에요: {path}\n폴더를 선택해 주세요.")
        }
        FolderRefusal::HoldsWorktrees { path } => {
            format!("저장소의 워크트리만 있는 폴더예요: {path}\n그중 하나를 선택해 주세요.")
        }
        FolderRefusal::Taken { project } => format!(
            "'{project}' 프로젝트가 이 폴더를 사용해요.\n\
             다른 폴더를 선택하거나 그 프로젝트를 먼저 제거해 주세요."
        ),
        FolderRefusal::ThreadRunning { thread } => {
            format!(
                "'{thread}' 스레드가 실행 중이에요.\n\
                 끝날 때까지 기다리거나 중지한 다음 다시 시도해 주세요."
            )
        }
        FolderRefusal::StepRunning { run } => format!(
            "'{run}' 워크플로우의 단계가 실행 중이에요.\n\
             끝날 때까지 기다리거나 일시 중지한 다음 다시 시도해 주세요."
        ),
        FolderRefusal::TerminalOpen { thread } => match thread {
            Some(thread) => format!(
                "'{thread}' 스레드의 터미널이 이전 폴더에 열려 있어요.\n\
                 터미널을 닫고 다시 시도해 주세요."
            ),
            None => {
                "이전 폴더에 터미널이 열려 있어요.\n터미널을 닫고 다시 시도해 주세요.".to_owned()
            }
        },
        FolderRefusal::OtherRepository { .. } | FolderRefusal::Unknown => {
            "서버가 이 폴더를 거절했어요.\ntern을 업데이트하면 이유를 볼 수 있어요.".to_owned()
        }
    },
    failed: |error| format!("폴더를 변경하지 못했어요. {error}"),
    old_server: "이 서버는 프로젝트의 폴더를 변경할 수 없어요.\n\
                 서버를 업데이트한 다음 다시 시도해 주세요.",
    other_repository_title: "이 폴더를 사용할까요?",
    other_repository: |folder, is_repository| {
        let what = if is_repository {
            format!("프로젝트와 다른 Git 저장소의 폴더예요: {folder}")
        } else {
            format!("Git 저장소가 아닌 폴더예요: {folder}\n프로젝트의 폴더는 Git 저장소였어요.")
        };
        format!(
            "{what}\n\n스레드는 이 폴더에서 이어져요.\n\
             이전에 만든 변경 사항과 Claude의 메모리는 이전 폴더에 남아요."
        )
    },
};
