//! The text about each agent's own global skills, in English and Korean.
//! `docs/l10n.md` governs how it reads. What the forms share with the skills
//! written in tern is in [`super::super::text`].

use gpui_kit::App;
use tern_l10n::Locale;
use tern_protocol::global_skills::GlobalSkillsProblem as Problem;
use tern_providers::global_skills::{FileProblem, Refusal};

/// The text in the language the window shows.
pub(crate) fn text(cx: &App) -> &'static Text {
    match tern_ui::text::locale(cx) {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

pub(crate) struct Text {
    /// The button that opens an agent's skills under its row.
    pub(crate) open: &'static str,
    pub(crate) old_server: &'static str,
    pub(crate) not_managed: &'static str,
    pub(crate) loading: &'static str,
    pub(crate) retry: &'static str,
    pub(crate) none: &'static str,
    pub(crate) view: &'static str,
    pub(crate) read_only: &'static str,
    pub(crate) folder_read_only: &'static str,
    pub(crate) folder_unreadable: &'static str,
    pub(crate) linked: &'static str,
    pub(crate) unreadable: &'static str,
    pub(crate) add_title: fn(&str) -> String,
    pub(crate) view_title: &'static str,
    /// What the text area holds, with the folder the skill is in.
    pub(crate) file_help: fn(&str) -> String,
    pub(crate) close: &'static str,
    /// The skill's name and the folder it is in.
    pub(crate) delete_body: fn(&str, &str) -> String,
    pub(crate) file_empty: &'static str,
    pub(crate) file_too_long: &'static str,
    /// The connection the skill was read on is not the window's any more, so
    /// what a form holds was not saved.
    pub(crate) disconnected: &'static str,
    /// The same, for a skill that was not deleted.
    pub(crate) not_deleted: &'static str,
    pub(crate) not_allowed: &'static str,
    pub(crate) unsupported: &'static str,
    pub(crate) invalid: &'static str,
    pub(crate) taken: &'static str,
    pub(crate) missing: &'static str,
    pub(crate) changed: &'static str,
    pub(crate) denied: &'static str,
    /// Any other failure, in the server's words.
    pub(crate) failed: fn(&str) -> String,
}

impl Text {
    pub(crate) fn file_problem(&self, problem: FileProblem) -> &'static str {
        match problem {
            FileProblem::Empty => self.file_empty,
            FileProblem::TooLong => self.file_too_long,
        }
    }

    pub(crate) fn refusal(&self, refusal: &Refusal) -> String {
        let problem = match refusal {
            Refusal::NotAllowed => return self.not_allowed.to_owned(),
            Refusal::Other(error) => return (self.failed)(error),
            Refusal::Problem(problem) => problem,
        };
        match problem {
            Problem::Unsupported => self.unsupported,
            // `Failed` arrives as `Refusal::Other`, with what the server says of it.
            Problem::Invalid | Problem::Failed => self.invalid,
            Problem::Taken => self.taken,
            Problem::Missing => self.missing,
            Problem::Changed => self.changed,
            Problem::Linked => self.linked,
            Problem::ReadOnly => self.denied,
            Problem::Unreadable => self.unreadable,
        }
        .to_owned()
    }
}

const EN: Text = Text {
    open: "Edit global skills",
    old_server: "Update tern on the server's computer to edit each agent's own global skills here.",
    not_managed: "This agent's own global skills cannot be edited here.",
    loading: "Loading global skills…",
    retry: "Try again",
    none: "No skills in this folder",
    view: "View",
    read_only: "Read-only",
    folder_read_only: "tern has no permission to write to this folder, so its skills can only be viewed.",
    folder_unreadable: "tern cannot read this folder. Check that it is a folder and that you have permission to open it.",
    linked: "This skill is a link to another place, so it cannot be opened here. Edit it where it is kept.",
    unreadable: "This SKILL.md cannot be opened. It may not be text, or it may be over 1 MB.",
    add_title: |agent| format!("Add Skill to {agent}"),
    view_title: "View Skill",
    file_help: |folder| {
        format!(
            "The whole SKILL.md of this skill in {folder}. The agent reads the name and the description between the --- lines at the top."
        )
    },
    close: "Close",
    delete_body: |name, folder| {
        format!(
            "This deletes the \"{name}\" folder in {folder} with every file in it. No agent that reads this folder will have the skill, and you cannot undo it."
        )
    },
    file_empty: "Enter the text of the skill.",
    file_too_long: "Keep SKILL.md to 1 MB.",
    disconnected: "The connection to the server changed, so nothing was saved. Copy what you wrote, then open the skill again.",
    not_deleted: "The connection to the server changed, so the skill was not deleted. Open the list again.",
    not_allowed: "This connection has no permission to manage the server's skills. Connect again with a link that has it.",
    unsupported: "This agent's global skills can no longer be edited here. Check its settings.",
    invalid: "The server did not accept this skill. Close this and open the list again.",
    taken: "This agent already has a skill or a folder with this name.",
    missing: "This skill is no longer there. It may have been deleted or renamed elsewhere.",
    changed: "This skill changed elsewhere while it was open, so it was not saved. Copy what you wrote, then open it again.",
    denied: "tern has no permission to write to this skill. Check the permissions of its folder.",
    failed: |error| format!("Could not finish that: {error}"),
};

const KO: Text = Text {
    open: "전역 스킬 편집",
    old_server: "이 서버가 있는 컴퓨터의 tern을 업데이트하면 에이전트마다 가진 전역 스킬을 여기서 편집할 수 있어요.",
    not_managed: "이 에이전트의 전역 스킬은 여기서 편집할 수 없어요.",
    loading: "전역 스킬을 불러오는 중…",
    retry: "다시 시도",
    none: "이 폴더에 스킬이 없어요",
    view: "보기",
    read_only: "읽기 전용",
    folder_read_only: "이 폴더에 쓰기 권한이 없어서 스킬을 볼 수만 있어요.",
    folder_unreadable: "이 폴더를 읽을 수 없어요. 폴더가 맞는지, 열 권한이 있는지 확인하세요.",
    linked: "다른 위치로 연결된 링크라서 여기서 열 수 없어요. 원래 위치에서 편집하세요.",
    unreadable: "SKILL.md를 열 수 없어요. 텍스트가 아니거나 1MB가 넘는 파일일 수 있어요.",
    add_title: |agent| format!("{agent}에 스킬 추가"),
    view_title: "스킬 보기",
    file_help: |folder| {
        format!(
            "{folder}에 있는 이 스킬의 SKILL.md 전체예요. 에이전트는 맨 위 --- 사이에 있는 이름과 설명을 읽어요."
        )
    },
    close: "닫기",
    delete_body: |name, folder| {
        format!(
            "{folder}에서 \"{name}\" 폴더를 그 안의 파일까지 모두 삭제해요. 이 폴더를 읽는 에이전트는 모두 이 스킬을 쓸 수 없게 되고 되돌릴 수 없어요."
        )
    },
    file_empty: "스킬 내용을 입력하세요.",
    file_too_long: "SKILL.md는 1MB까지 저장할 수 있어요.",
    disconnected: "서버 연결이 바뀌어서 저장하지 않았어요. 쓴 내용을 복사한 뒤 스킬을 다시 여세요.",
    not_deleted: "서버 연결이 바뀌어서 스킬을 삭제하지 않았어요. 목록을 다시 여세요.",
    not_allowed: "이 연결에는 서버의 스킬을 관리할 권한이 없어요. 권한이 있는 링크로 다시 연결하세요.",
    unsupported: "이제 이 에이전트의 전역 스킬을 여기서 편집할 수 없어요. 에이전트 설정을 확인하세요.",
    invalid: "서버가 이 스킬을 받지 않았어요. 닫은 뒤 목록을 다시 여세요.",
    taken: "이 에이전트에 같은 이름의 스킬이나 폴더가 이미 있어요.",
    missing: "스킬이 더 이상 없어요. 다른 곳에서 삭제했거나 이름을 바꿨을 수 있어요.",
    changed: "여는 동안 다른 곳에서 스킬이 바뀌어서 저장하지 않았어요. 쓴 내용을 복사한 뒤 다시 여세요.",
    denied: "이 스킬에 쓰기 권한이 없어요. 폴더 권한을 확인하세요.",
    failed: |error| format!("작업을 끝내지 못했어요: {error}"),
};
