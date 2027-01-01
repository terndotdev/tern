use tern_server_paths::links;
#[cfg(unix)]
use tern_server_paths::testing::{Right, keep_from_user};

use super::*;

/// The folders of a provider that reads two, in a home of its own beside a file that is none of
/// theirs. Neither folder is there yet.
struct Fixture {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    folders: Vec<PathBuf>,
}

const SECRET: &str = "---\ndescription: A secret.\n---\nnobody reads this";

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = canonicalize(scratch.path()).unwrap();
        // A whole skill outside the folders, so only a check of where it is keeps it apart.
        fs::create_dir_all(home.join("outside")).unwrap();
        fs::write(home.join("outside").join(FILE), SECRET).unwrap();
        Self {
            folders: vec![home.join(".agent/skills"), home.join(".shared/skills")],
            home,
            _scratch: scratch,
        }
    }

    fn folder(&self) -> String {
        self.folders[0].display().to_string()
    }

    fn create(&self, name: &str) -> Answer<PathBuf> {
        create(
            &self.folders,
            &CreateGlobalSkillInput {
                instance_id: "agent".into(),
                name: name.into(),
                description: " Reviews a change. ".into(),
                instructions: "Read the diff.\n".into(),
            },
        )
    }

    fn update(&self, name: &str, contents: &str, revision: &str) -> Answer<()> {
        update(
            &self.folders,
            &UpdateGlobalSkillInput {
                instance_id: "agent".into(),
                folder: self.folder(),
                name: name.into(),
                contents: contents.into(),
                revision: revision.into(),
            },
        )
    }

    /// What the list says of each skill in the first folder.
    fn listed(&self) -> Vec<(String, SkillAccess)> {
        list(&self.folders).folders[0]
            .skills
            .iter()
            .map(|skill| (skill.name.clone(), skill.access))
            .collect()
    }

    fn untouched(&self) -> bool {
        fs::read_to_string(self.home.join("outside").join(FILE)).unwrap() == SECRET
            && fs::read_dir(self.home.join("outside")).unwrap().count() == 1
    }
}

fn reason<T: std::fmt::Debug>(answer: Answer<T>) -> Problem {
    answer.unwrap_err().reason
}

#[test]
fn a_skill_is_made_read_changed_and_removed_in_the_providers_folder() {
    let fixture = Fixture::new();
    let empty = list(&fixture.folders);
    assert_eq!(empty.folders.len(), 2);
    assert!(empty.folders.iter().all(|folder| folder.skills.is_empty()));
    assert_eq!(empty.folders[0].access, SkillAccess::Edit);

    assert_eq!(fixture.create("review").unwrap(), fixture.folders[0]);
    let listed = list(&fixture.folders);
    assert_eq!(
        listed.folders[0].skills,
        [GlobalSkill {
            name: "review".into(),
            description: Some("Reviews a change.".into()),
            access: SkillAccess::Edit,
        }]
    );
    let opened = read(&fixture.folders, &fixture.folder(), "review").unwrap();
    assert_eq!(
        opened.contents,
        "---\nname: review\ndescription: \"Reviews a change.\"\n---\n\nRead the diff.\n"
    );

    // Keys tern does not know, and the other files of the skill, stay as the user has them.
    let dir = fixture.folders[0].join("review");
    fs::write(dir.join("check.py"), "print()").unwrap();
    let edited = "---\ndescription: Reviews.\nallowed-tools: Read\n---\nRead it all.\r\nNo newline";
    fixture.update("review", edited, &opened.revision).unwrap();
    assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), edited);
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");

    delete(&fixture.folders, &fixture.folder(), "review").unwrap();
    assert!(!dir.exists());
    assert!(fixture.listed().is_empty());
    assert_eq!(
        reason(delete(&fixture.folders, &fixture.folder(), "review")),
        Problem::Missing
    );
}

#[test]
fn nothing_outside_the_providers_folders_is_reached_by_name() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let outside = fixture.home.join("outside").display().to_string();
    for name in [
        "",
        ".",
        "..",
        "../../outside",
        "review/../../../outside",
        "/outside",
        outside.as_str(),
        "..\\..\\outside",
        "C:\\outside",
        "C:outside",
        "review/SKILL.md",
        ".hidden",
        "review\0",
    ] {
        let folder = fixture.folder();
        assert_eq!(
            reason(read(&fixture.folders, &folder, name)),
            Problem::Invalid,
            "{name:?}"
        );
        assert_eq!(
            reason(fixture.update(name, "text", "")),
            Problem::Invalid,
            "{name:?}"
        );
        assert_eq!(
            reason(delete(&fixture.folders, &folder, name)),
            Problem::Invalid,
            "{name:?}"
        );
        assert_eq!(reason(fixture.create(name)), Problem::Invalid, "{name:?}");
    }
    // A folder is one of the provider's by its whole path, not by where it leads.
    let detour = fixture.folders[0].join("../skills").display().to_string();
    for folder in [
        "",
        ".",
        &outside,
        &detour,
        &fixture.home.display().to_string(),
    ] {
        assert_eq!(
            reason(read(&fixture.folders, folder, "review")),
            Problem::Invalid,
            "{folder}"
        );
        assert_eq!(
            reason(delete(&fixture.folders, folder, "outside")),
            Problem::Invalid,
            "{folder}"
        );
    }
    assert!(fixture.untouched());
    assert_eq!(fixture.listed(), [("review".into(), SkillAccess::Edit)]);
}

#[test]
fn a_new_skills_name_and_text_follow_the_rules_agents_read_by() {
    let fixture = Fixture::new();
    for name in ["Review", "a b", "-a", "a--b", "a.b", &"a".repeat(65)] {
        assert_eq!(reason(fixture.create(name)), Problem::Invalid, "{name}");
    }
    let without = CreateGlobalSkillInput {
        instance_id: "agent".into(),
        name: "review".into(),
        description: " ".into(),
        instructions: "x".into(),
    };
    assert_eq!(reason(create(&fixture.folders, &without)), Problem::Invalid);
    assert!(!fixture.folders[0].exists());
    assert_eq!(reason(create(&[], &without)), Problem::Invalid);

    // One name for both folders, whatever has it.
    fs::create_dir_all(fixture.folders[1].join("review")).unwrap();
    assert_eq!(reason(fixture.create("review")), Problem::Taken);
    assert!(!fixture.folders[0].join("review").exists());
}

#[test]
fn a_linked_skill_is_listed_and_never_followed() {
    let fixture = Fixture::new();
    fixture.create("own").unwrap();
    let (root, outside) = (&fixture.folders[0], fixture.home.join("outside"));
    // A skill that is a link, one whose file is, and a link that is no skill.
    links::make(&outside, &root.join("folder")).unwrap();
    fs::create_dir(root.join("file")).unwrap();
    links::make(&outside.join(FILE), &root.join("file").join(FILE)).unwrap();
    links::make(&fixture.home, &root.join("home")).unwrap();
    // Without Developer Mode Windows gives the file a second name instead of a link.
    let linked = root.join("file").join(FILE).is_symlink();

    let listed = list(&fixture.folders).folders.remove(0).skills;
    let link = listed.iter().find(|skill| skill.name == "folder").unwrap();
    assert_eq!(link.access, SkillAccess::Linked);
    assert_eq!(link.description, None);
    assert!(listed.iter().all(|skill| skill.name != "home"));
    let folder = fixture.folder();
    for name in ["folder", "file"]
        .into_iter()
        .filter(|name| linked || *name != "file")
    {
        assert_eq!(
            reason(read(&fixture.folders, &folder, name)),
            Problem::Linked
        );
        assert_eq!(
            reason(fixture.update(name, "text", &revision(SECRET))),
            Problem::Linked
        );
        assert_eq!(
            reason(delete(&fixture.folders, &folder, name)),
            Problem::Linked
        );
    }
    assert_eq!(reason(fixture.create("folder")), Problem::Taken);
    assert!(fixture.untouched());

    // A link inside a skill goes with it, not what it leads to.
    links::make(&outside, &root.join("own").join("notes")).unwrap();
    delete(&fixture.folders, &folder, "own").unwrap();
    assert!(!root.join("own").exists());
    assert!(fixture.untouched());
}

#[test]
fn a_providers_folder_may_be_a_link_itself() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let account = fixture.home.join("account/skills");
    fs::create_dir_all(account.parent().unwrap()).unwrap();
    links::make(&fixture.folders[0], &account).unwrap();
    let folders = [account.clone()];
    let path = account.display().to_string();
    assert!(read(&folders, &path, "review").is_ok());
    assert!(includes(&fixture.folders, &account));
    assert!(!includes(&fixture.folders, &fixture.home));
    delete(&folders, &path, "review").unwrap();
    assert!(fixture.listed().is_empty());

    // One that leads nowhere is not taken for a folder to make.
    fs::remove_dir_all(&fixture.folders[0]).unwrap();
    assert_eq!(list(&folders).folders[0].access, SkillAccess::Unreadable);
}

#[test]
fn a_file_that_changed_since_it_was_opened_is_kept() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let opened = read(&fixture.folders, &fixture.folder(), "review").unwrap();
    let file = fixture.folders[0].join("review").join(FILE);
    fs::write(&file, "the agent's own edit").unwrap();
    assert_eq!(
        reason(fixture.update("review", "mine", &opened.revision)),
        Problem::Changed
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "the agent's own edit");
    let again = read(&fixture.folders, &fixture.folder(), "review").unwrap();
    for text in [" \n", &"x".repeat(MAX_BYTES + 1)] {
        assert_eq!(
            reason(fixture.update("review", text, &again.revision)),
            Problem::Invalid
        );
    }
    fixture.update("review", "mine", &again.revision).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
}

#[test]
fn what_is_no_text_or_too_long_is_listed_and_not_opened() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let root = &fixture.folders[0];
    let skill = |name: &str, bytes: &[u8]| {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join(FILE), bytes).unwrap();
    };
    skill("binary", &[0xff, 0xfe]);
    skill("long", &vec![b'x'; MAX_BYTES + 1]);
    skill(".system", b"Codex's own");
    fs::create_dir(root.join("no-skill")).unwrap();
    fs::write(root.join("README.md"), "about").unwrap();
    assert_eq!(
        fixture.listed(),
        [
            ("binary".into(), SkillAccess::Unreadable),
            ("long".into(), SkillAccess::Unreadable),
            ("review".into(), SkillAccess::Edit),
        ]
    );
    assert_eq!(
        reason(read(&fixture.folders, &fixture.folder(), "long")),
        Problem::Unreadable
    );
    assert_eq!(
        reason(read(&fixture.folders, &fixture.folder(), "no-skill")),
        Problem::Missing
    );
}

#[test]
fn a_file_marked_read_only_is_read_and_not_changed() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let file = fixture.folders[0].join("review").join(FILE);
    let mark = |read_only: bool| {
        let mut permissions = file.metadata().unwrap().permissions();
        permissions.set_readonly(read_only);
        fs::set_permissions(&file, permissions).unwrap();
    };
    mark(true);
    assert_eq!(fixture.listed(), [("review".into(), SkillAccess::ReadOnly)]);
    let opened = read(&fixture.folders, &fixture.folder(), "review").unwrap();
    assert_eq!(
        reason(fixture.update("review", "mine", &opened.revision)),
        Problem::ReadOnly
    );
    assert_eq!(
        reason(delete(&fixture.folders, &fixture.folder(), "review")),
        Problem::ReadOnly
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), opened.contents);
    mark(false);
    assert_eq!(fixture.listed(), [("review".into(), SkillAccess::Edit)]);
}

/// Root may write anywhere, so there the folder's mode says nothing.
// Not on Windows: a program of an administrator, as on CI, may open a folder that refuses it.
#[cfg(unix)]
#[test]
fn a_folder_the_system_keeps_from_the_server_is_read_only() {
    let fixture = Fixture::new();
    fixture.create("review").unwrap();
    let root = &fixture.folders[0];
    let kept = keep_from_user(root, Right::Add).unwrap();
    if access::may_change(root) {
        return;
    }
    let listed = list(&fixture.folders).folders.remove(0);
    assert_eq!(listed.access, SkillAccess::ReadOnly);
    assert_eq!(listed.skills[0].access, SkillAccess::ReadOnly);
    assert_eq!(reason(fixture.create("other")), Problem::ReadOnly);
    // Refused before a file of it is gone.
    assert_eq!(
        reason(delete(&fixture.folders, &fixture.folder(), "review")),
        Problem::ReadOnly
    );
    drop(kept);
    assert!(root.join("review").join(FILE).is_file());
}
