//! The No project: the project whose folder is its server's own, which the
//! server's config names (`scratchWorkspaceRoot`). Its threads work without a
//! project, each in a folder of its own. The sidebar lists it as it does any
//! project, under its own icon.
//!
//! Ported from `isScratchProject` in
//! `upstream/packages/client-runtime/src/state/projects.ts`. Upstream shows
//! the title the server made it with; tern says it in the user's language.

use tern_core::RpcError;
use tern_core::paths::key as folder_key;
use tern_l10n::Locale;
use tern_protocol::project::ENSURE_SCRATCH;
use tern_protocol::shell::ProjectShell;

/// The title a server gives it (`SCRATCH_TITLE` in `tern-server-projects`),
/// which is also what it is called in English.
const EN: &str = "No project";
const KO: &str = "프로젝트 없음";

/// Whether `project` is the No project of the server whose config names
/// `scratch`.
pub fn is_no_project(project: &ProjectShell, scratch: Option<&str>) -> bool {
    scratch.is_some_and(|scratch| folder_key(&project.workspace_root) == folder_key(scratch))
}

/// Calls the No project of `projects` what `locale` does, in place of the
/// title its server gave it, so everything that shows a project's title says
/// it so. One the user renamed keeps its name. Tells whether it has another name now.
pub fn name_in(projects: &mut [ProjectShell], scratch: Option<&str>, locale: Locale) -> bool {
    let named = projects
        .iter_mut()
        .filter(|project| [EN, KO].contains(&project.title.as_str()))
        .find(|project| is_no_project(project, scratch));
    let name = tern_l10n::pick(locale, EN, KO);
    let Some(project) = named.filter(|project| project.title != name) else {
        return false;
    };
    project.title = name.to_owned();
    true
}

/// Why a server did not give its No project.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// It is from before it could.
    TooOld,
    Failed(String),
}

impl From<RpcError> for Refusal {
    fn from(error: RpcError) -> Self {
        let said = match &error {
            // An unknown method ends the request this way.
            RpcError::Defect(defect) if defect.to_string().contains(ENSURE_SCRATCH) => {
                return Self::TooOld;
            }
            // The server words it for the user, with what to do about it.
            RpcError::Failed(error) => error["message"].as_str(),
            _ => None,
        };
        Self::Failed(said.map_or_else(|| error.to_string(), str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use tern_protocol::ids::ProjectId;

    fn project(title: &str, folder: &str) -> ProjectShell {
        serde_json::from_value(json!({
            "id": ProjectId(title.into()),
            "title": title,
            "workspaceRoot": folder,
            "createdAt": "2026-12-25T00:00:00.000Z",
            "updatedAt": "2026-12-25T00:00:00.000Z",
        }))
        .unwrap()
    }

    #[test]
    fn the_no_project_is_known_by_its_folder_on_every_system() {
        let at = |folder: &str| project("No project", folder);
        assert!(is_no_project(&at("/t/scratch"), Some("/t/scratch/")));
        assert!(is_no_project(
            &at(r"C:\Users\Me\tern\scratch"),
            Some("c:/users/me/tern/scratch")
        ));
        // A project of the same name elsewhere, or inside it, is one like any other.
        assert!(!is_no_project(&at("/work/scratch"), Some("/t/scratch")));
        assert!(!is_no_project(&at("/t/scratch/one"), Some("/t/scratch")));
        // A server that offers none has none.
        assert!(!is_no_project(&at("/t/scratch"), None));
    }

    #[test]
    fn its_title_follows_the_language_until_the_user_names_it() {
        let scratch = Some("/t/scratch");
        let titles = |projects: &[ProjectShell]| -> Vec<String> {
            projects
                .iter()
                .map(|project| project.title.clone())
                .collect()
        };
        let mut projects = [
            project("No project", "/work/none"),
            project("No project", "/t/scratch"),
        ];
        name_in(&mut projects, scratch, Locale::Korean);
        assert_eq!(titles(&projects), ["No project", KO]);
        name_in(&mut projects, scratch, Locale::English);
        assert_eq!(titles(&projects), ["No project", "No project"]);

        let mut renamed = [project("Questions", "/t/scratch")];
        name_in(&mut renamed, scratch, Locale::Korean);
        assert_eq!(titles(&renamed), ["Questions"]);
    }

    #[test]
    fn a_refusal_tells_a_server_that_is_too_old_from_one_that_failed() {
        let defect = |said: &str| Refusal::from(RpcError::Defect(json!(said)));
        assert_eq!(
            defect("Unknown request tag: projects.ensureScratch"),
            Refusal::TooOld
        );
        assert!(matches!(defect("out of memory"), Refusal::Failed(_)));
        let refused = RpcError::Failed(json!({
            "_tag": "OrchestrationDispatchCommandError",
            "message": "Threads without a project are off because …",
        }));
        assert_eq!(
            Refusal::from(refused),
            Refusal::Failed("Threads without a project are off because …".into())
        );
    }
}
