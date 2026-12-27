//! A backup file the user opened, before anything of it is taken in.

use std::collections::BTreeMap;
use std::path::Path;

use tern_core::paths;
use tern_protocol::backup::{BackupFolderMove, BackupImportInput, BackupPreview, BackupProject};

use crate::{Choice, Part};

/// What the file holds, and what the user chose to take in of it.
#[derive(Debug, Clone)]
pub struct Import {
    preview: BackupPreview,
    chosen: Choice,
    /// The folders the user chose for projects, by where each was.
    moved: BTreeMap<String, String>,
    agreed: bool,
}

/// A project of the file, with the folder it gets here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub title: String,
    pub from: String,
    pub to: String,
    /// Whether `to` is a folder here.
    pub exists: bool,
    /// Whether the user is asked where it is: the server found no folder for
    /// it, or there is none where it goes now.
    pub asks: bool,
}

impl Import {
    pub fn new(preview: BackupPreview) -> Self {
        let chosen = Choice::of(preview.sections.iter().map(|size| size.section));
        Self {
            preview,
            chosen,
            moved: BTreeMap::new(),
            agreed: false,
        }
    }

    pub fn preview(&self) -> &BackupPreview {
        &self.preview
    }

    pub fn chosen(&self) -> &Choice {
        &self.chosen
    }

    /// Takes `part` in or leaves it. The user agreed to replace the files of
    /// the parts chosen then, so another choice asks again.
    pub fn choose(&mut self, part: Part, on: bool) {
        let before = self.replaces().len();
        self.chosen.set(part, on);
        if self.replaces().len() != before {
            self.agreed = false;
        }
    }

    /// The files on this computer outside of tern that what was chosen
    /// replaces with different ones.
    pub fn replaces(&self) -> Vec<&str> {
        (self.preview.agents.iter())
            .filter(|agent| self.chosen.has(Part::Agent(agent.agent)))
            .flat_map(|agent| agent.replaces.iter().map(String::as_str))
            .collect()
    }

    pub fn agreed(&self) -> bool {
        self.agreed
    }

    pub fn agree(&mut self, agreed: bool) {
        self.agreed = agreed;
    }

    /// The projects with the folder each gets here: the one the user chose,
    /// or the same place in the folder they chose for one around it, as the
    /// server puts them.
    pub fn projects(&self) -> Vec<Project> {
        let place = |project: &BackupProject| {
            let around = (self.moved.iter())
                .filter_map(|(from, to)| Some((from, moved(&project.from, from, to)?)))
                .max_by_key(|(from, ..)| from.len());
            let (to, exists) = match around {
                Some((_, to)) => {
                    let exists = Path::new(&to).is_dir();
                    (to, exists)
                }
                None => (project.to.clone(), project.exists),
            };
            Project {
                title: project.title.clone(),
                from: project.from.clone(),
                to,
                exists,
                asks: !(project.exists && exists),
            }
        };
        self.preview.projects.iter().map(place).collect()
    }

    /// Has the project that was in `from` be in `to` here.
    pub fn move_project(&mut self, from: &str, to: String) {
        self.moved.insert(from.to_owned(), to);
    }

    /// What to ask of the server. `None` while nothing is chosen, or files
    /// would be replaced that the user did not agree to.
    pub fn input(&self) -> Option<BackupImportInput> {
        let replaces = self.replaces();
        if self.chosen.is_empty() || !replaces.is_empty() && !self.agreed {
            return None;
        }
        let moves = self.moved.iter().map(|(from, to)| BackupFolderMove {
            from: from.clone(),
            to: to.clone(),
        });
        Some(BackupImportInput {
            import_id: self.preview.import_id.clone(),
            sections: self.chosen.sections(),
            agents: self.chosen.agents(),
            projects: moves.collect(),
            replaces: replaces.into_iter().map(str::to_owned).collect(),
        })
    }
}

/// Where `path` is once `folder` is at `to`, when it is that folder or in it. Both are written as
/// the computer they come from writes them, so a folder of Windows counts in any case and with
/// either separator, as the server takes it.
fn moved(path: &str, folder: &str, to: &str) -> Option<String> {
    if paths::key(path) == paths::key(folder) {
        return Some(to.to_owned());
    }
    paths::relative(path, folder).map(|inside| paths::join(to, &inside))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;
    use tern_protocol::backup::{BackupAgent, BackupSection};

    const CLAUDE: Part = Part::Agent(BackupAgent::Claude);
    const CODEX: Part = Part::Agent(BackupAgent::Codex);

    #[test]
    fn files_outside_of_tern_are_replaced_only_after_the_user_agrees() {
        let mut import = Import::new(testing::preview());
        assert!(import.replaces().is_empty());
        let input = import.input().unwrap();
        assert_eq!((input.agents.len(), input.sections.len()), (0, 3));

        import.choose(CLAUDE, true);
        assert_eq!(import.input(), None);
        import.agree(true);
        let input = import.input().unwrap();
        assert_eq!(input.replaces, testing::preview().agents[0].replaces);

        // Agreeing to one CLI's files is no word on another's.
        import.choose(CODEX, true);
        assert_eq!(import.input(), None);
        import.agree(true);
        assert!(import.input().is_some());
        // A part that replaces nothing outside of tern leaves the answer.
        import.choose(Part::Section(BackupSection::App), false);
        assert!(import.input().is_some());
    }

    #[test]
    fn nothing_chosen_is_nothing_to_import() {
        let mut import = Import::new(testing::preview());
        for section in import.chosen().sections() {
            import.choose(Part::Section(section), false);
        }
        assert_eq!(import.input(), None);
    }

    #[test]
    fn the_user_is_asked_about_a_project_without_a_folder_here() {
        let folder = std::env::temp_dir().display().to_string();
        let asked = |import: &Import| -> Vec<String> {
            let projects = import.projects().into_iter();
            projects.filter(|it| it.asks).map(|it| it.title).collect()
        };
        let mut import = Import::new(testing::preview());
        assert_eq!(asked(&import), ["shop-api"]);
        // Still one of theirs once they chose, so what they chose shows.
        import.move_project("/Users/al/Developer/shop-api", folder.clone());
        assert_eq!(asked(&import), ["shop-api"]);
        assert!(import.projects().iter().all(|project| project.exists));
        // One the server found is theirs once it goes where nothing is.
        import.move_project("/Users/al/Developer/tern", folder);
        assert_eq!(asked(&import), ["shop-api"]);
        import.move_project("/Users/al/Developer/tern", "/no/such/folder".into());
        assert_eq!(asked(&import), ["tern", "shop-api"]);
    }

    fn project(title: &str, from: &str) -> BackupProject {
        BackupProject {
            title: title.into(),
            from: from.into(),
            to: format!("/home/bo{from}"),
            exists: false,
        }
    }

    #[test]
    fn a_folder_of_windows_is_around_a_project_however_either_is_written() {
        let mut preview = testing::preview();
        preview.projects = vec![
            project("shop", r"C:\Work\shop"),
            project("api", "c:/work/Shop/services/api"),
            project("web", r"C:\work\SHOP\web"),
            project("again", "c:/work/shop/"),
            project("shopping", r"C:\Work\shopping"),
            project("other", r"D:\Work\shop\api"),
        ];
        let mut import = Import::new(preview);
        for (folder, separator) in [("/home/bo/shop", '/'), (r"E:\shop", '\\')] {
            import.move_project(r"C:\Work\shop", folder.into());
            let projects = import.projects();
            let to: Vec<String> = projects.into_iter().map(|project| project.to).collect();
            assert_eq!(to[1], format!("{folder}{separator}services{separator}api"));
            assert_eq!(to[2], format!("{folder}{separator}web"));
            assert_eq!([&to[0], &to[3]], [folder, folder]);
            assert_eq!(to[4], r"/home/boC:\Work\shopping");
            assert_eq!(to[5], r"/home/boD:\Work\shop\api");
        }
    }

    #[test]
    fn a_project_goes_along_with_the_folder_around_it() {
        let mut preview = testing::preview();
        preview.projects = vec![
            project("shop", "/work/shop"),
            project("api", "/work/shop/api"),
            project("web", "/work/shop/web"),
            project("shopping", "/work/shopping"),
        ];
        let mut import = Import::new(preview);
        let folder = std::env::temp_dir().display().to_string();
        import.move_project("/work/shop", folder.clone());
        import.move_project("/work/shop/web", "/no/such/folder".into());
        let projects = import.projects();
        let to: Vec<&str> = projects.iter().map(|project| project.to.as_str()).collect();
        let api = paths::join(&folder, "api");
        assert_eq!(
            to,
            [&folder, &api, "/no/such/folder", "/home/bo/work/shopping"]
        );
        assert!(projects[0].exists && !projects[1].exists && !projects[2].exists);
        let moves = import.input().unwrap().projects;
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0].from, "/work/shop");
    }
}
