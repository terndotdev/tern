//! Backup files between computers whose OSes write paths, names and permissions in other ways,
//! and imports onto folders that are on another disk.

use std::path::Path;

use super::*;
use crate::archive::{self, Item, Manifest};
use crate::chats;
use crate::relocate::testing::Disk;
use crate::remap::Style;

/// al's backup file with `edit` made to its unpacked files and its manifest.
fn edited(al: &Computer, edit: impl FnOnce(&Path, &mut Manifest)) -> String {
    let exported = al.export("a.tern-backup").unwrap();
    let files = al.home.join("files");
    let mut manifest = archive::read(Path::new(&exported.path), &files).unwrap();
    edit(&files, &mut manifest);
    let items = std::mem::take(&mut manifest.files)
        .into_iter()
        .map(|entry| {
            let mut item = Item::file(entry.path.clone(), files.join(entry.path));
            item.executable = entry.executable;
            item
        });
    let path = al.path("b.tern-backup");
    archive::write(Path::new(&path), manifest, &items.collect::<Vec<_>>()).unwrap();
    path
}

/// A computer of an OS as its backup file describes it.
struct Elsewhere {
    windows: bool,
    home: &'static str,
    base: &'static str,
    /// The folder of a thread without a project, as another program may write it.
    scratch: &'static str,
    /// A program outside of the home folder.
    program: &'static str,
}

const SYSTEMS: [Elsewhere; 2] = [
    Elsewhere {
        windows: false,
        home: "/Users/al",
        base: "/Users/al/Library/Application Support/tern/server",
        scratch: "/Users/al/Library/Application Support/tern/server/scratch/2026-12-24-hi-t1",
        program: "/opt/homebrew/bin/no-such-program",
    },
    Elsewhere {
        windows: true,
        home: r"C:\Users\al",
        base: r"C:\Users\al\AppData\Local\tern\server",
        scratch: "c:/users/al/appdata/local/tern/Server/scratch/2026-12-24-hi-t1",
        program: r"C:\Program Files\nodejs\no-such-program.cmd",
    },
];

/// A backup file from `from`, whose threads, projects and settings name its own folders.
fn made_on(from: &Elsewhere) -> (Computer, String) {
    let al = als();
    let path = edited(&al, |files, manifest| {
        let data = from.base.trim_end_matches("server");
        let data = data.trim_end_matches(['/', '\\']).to_owned();
        manifest.source.windows = from.windows;
        manifest.source.home = from.home.into();
        manifest.source.base = from.base.into();
        (manifest.source.config, manifest.source.data) = (data.clone(), data);
        let in_home = |path: &str| {
            let path = format!("{}/{path}", from.home);
            if from.windows {
                path.replace('/', "\\")
            } else {
                path
            }
        };
        let settings = json!({ "providerInstances": {
            "claudeAgent": { "driver": "claudeAgent", "config": {
                "binaryPath": from.program, "homePath": in_home("claude-work"),
            } },
            "codex": { "driver": "codex", "config": {
                "binaryPath": in_home(".local/bin/codex"), "homePath": "~/no-such-home",
                "shadowHomePath": in_home("no/such/shadow"), "launchArgs": "--verbose",
            } },
            "gemini": { "driver": "gemini", "config": { "binaryPath": "gemini" } },
            "agent": { "driver": "acpRegistry", "config": {
                "source": "local", "commandPath": "~/bin/no-such-agent",
            } },
        } });
        fs::write(files.join("server/settings.json"), settings.to_string()).unwrap();
        let app = json!({
            "theme": "dark", "nodePath": from.program, "gitCliPath": in_home("bin/git"),
            "dockerCliPath": "~/bin/docker", "xcodePath": "/no/such/Xcode.app",
        });
        fs::write(files.join("app/settings.json"), app.to_string()).unwrap();
        let database = Connection::open(files.join("chats/statev2.sqlite")).unwrap();
        for (sql, value) in [
            (
                "UPDATE projection_projects SET workspace_root = ?1",
                in_home("work"),
            ),
            (
                "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
                 created_at, updated_at) VALUES ('np', 'No project', ?1, '[]', 'x', 'x')",
                from.scratch
                    .trim_end_matches("/2026-12-24-hi-t1")
                    .to_owned(),
            ),
            (
                "UPDATE orchestration_v2_projection_threads \
                 SET payload_json = json_set(payload_json, '$.worktreePath', ?1)",
                from.scratch.to_owned(),
            ),
        ] {
            database.execute(sql, [value]).unwrap();
        }
    });
    (al, path)
}

fn import(computer: &Computer, path: &str) -> BackupPreview {
    let preview = computer.inspect(path).unwrap();
    let input = imports::everything_of(&preview);
    computer.backup.import(&input).unwrap();
    preview
}

#[test]
fn what_another_os_calls_its_places_does_not_stay_in_the_settings() {
    for from in &SYSTEMS {
        let (_al, path) = made_on(from);
        let bo = computer("bo", "tern");
        bo.write("bin/docker", "");
        let preview = import(&bo, &path);
        // The folder tern keeps for threads without a project is not one to ask about.
        let projects: Vec<_> = (preview.projects.iter())
            .map(|project| (project.title.as_str(), project.to.clone()))
            .collect();
        assert_eq!(projects, [("One", bo.path("work"))], "{}", from.home);

        assert_eq!(bo.start().outcome.unwrap().error, None);
        let instances = &bo.json("server/userdata/settings.json")["providerInstances"];
        for (instance, expected) in [
            ("claudeAgent", json!({})),
            ("codex", json!({ "launchArgs": "--verbose" })),
            ("gemini", json!({ "binaryPath": "gemini" })),
            ("agent", json!({ "source": "local" })),
        ] {
            assert_eq!(instances[instance]["config"], expected, "{}", from.home);
        }
        assert_eq!(
            bo.json("settings.json"),
            json!({ "theme": "dark", "dockerCliPath": "~/bin/docker" })
        );
        // The thread without a project has its folder here to go on in.
        let folder = "SELECT json_extract(payload_json, '$.worktreePath') \
                      FROM orchestration_v2_projection_threads";
        let folder = PathBuf::from(bo.text(folder));
        assert!(folder.is_dir(), "{}", folder.display());
        let made: Vec<_> = fs::read_dir(bo.home.join(".tern").join("scratch"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(made, ["2026-12-24-hi-t1"]);
    }
}

#[test]
fn a_thread_without_a_project_is_found_however_its_folder_is_written() {
    let al = computer("al", "tern");
    fill(&al, "One", "work");
    let named = |folders: &[&str], root: &str, style: Style| {
        let database = al.database();
        database
            .execute("DELETE FROM orchestration_v2_projection_threads", [])
            .unwrap();
        for (id, folder) in folders.iter().enumerate() {
            let sql = "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, \
                 title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, \
                 payload_json) VALUES (?1, 'p1', 'x', 'x', 'x', 'x', 'x', 'x', ?2)";
            let thread = json!({ "worktreePath": folder }).to_string();
            let id = format!("t{id}");
            database.execute(sql, [id, thread]).unwrap();
        }
        chats::folders_in(&database, root, style).unwrap()
    };
    let windows = [
        r"C:\tern\server\scratch\one",
        "c:/tern/Server/scratch/two",
        // One folder there, so it is made once.
        r"C:\tern\server\scratch\TWO\",
        r"C:\tern\server\scratch",
        r"C:\tern\server\scratch\one\below",
        r"C:\tern\server\scratch\..",
        r"C:\tern\server\scratch\D:",
        r"C:\tern\server\scratched\three",
        r"D:\tern\server\scratch\four",
    ];
    assert_eq!(
        named(&windows, r"C:\tern\server\scratch", Style::Windows),
        ["one", "two"]
    );
    let posix = [
        "/tern/server/scratch/one",
        "/tern/server/scratch/ONE",
        "/Tern/server/scratch/two",
        "/tern/server/scratch/../three",
    ];
    assert_eq!(
        named(&posix, "/tern/server/scratch", Style::Posix),
        ["ONE", "one"]
    );
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(fs::metadata(path).unwrap().permissions().mode())
}

/// Windows has no such thing, so there tern goes by what a file is.
#[cfg(windows)]
fn set_mode(_path: &Path, _mode: u32) {}

#[cfg(windows)]
fn mode(_path: &Path) -> Option<u32> {
    None
}

#[test]
fn hook_scripts_arrive_ready_to_run() {
    let al = computer("al", "tern");
    let scripts = [
        (".claude/hooks/lint.sh", "#!/bin/sh\necho lint\n", true),
        (".codex/hooks/notify", "#!/usr/bin/env python3\n", true),
        (".gemini/hooks/table.json", "{}", false),
    ];
    for (path, text, runs) in scripts {
        al.write(path, text);
        set_mode(&al.home.join(path), if runs { 0o755 } else { 0o644 });
    }
    let path = edited(&al, |_, manifest| {
        let listed: Vec<_> = (manifest.files.iter())
            .filter(|file| file.path.starts_with("agents/"))
            .map(|file| file.executable)
            .collect();
        assert_eq!(listed, scripts.map(|(.., runs)| runs));
    });
    let bo = computer("bo", "tern");
    import(&bo, &path);
    assert_eq!(bo.start().outcome.unwrap().error, None);
    for (path, text, runs) in scripts {
        assert_eq!(bo.read(path), text);
        if let Some(mode) = mode(&bo.home.join(path)) {
            assert_eq!(mode & 0o700 == 0o700, runs, "{path}");
        }
    }
}

#[test]
fn names_that_differ_only_in_case_do_not_spoil_a_file() {
    let al = computer("al", "tern");
    for path in [
        ".claude/skills/pdf/README.md",
        ".claude/skills/pdf/readme.md",
        ".claude/skills/PDF/SKILL.md",
        ".claude/skills/pdf/SKILL.md",
        ".claude/skills/words/Notes",
        ".claude/skills/words/notes/a.md",
        "tern/server/userdata/workflows/Ship.json",
        "tern/server/userdata/workflows/ship.json",
        "tern/server/userdata/attachments/t1/a.png",
        "tern/server/userdata/attachments/T1/a.png",
    ] {
        // macOS and Windows take the second for the first, or refuse it.
        let path = al.home.join(path);
        let _ = fs::create_dir_all(path.parent().unwrap());
        let _ = fs::write(path, "{}");
    }
    let exported = al.export("a.tern-backup").unwrap();
    let bo = computer("bo", "tern");
    import(&bo, &exported.path);
    assert_eq!(bo.start().outcome.unwrap().error, None);
    let keeps_case = fs::read_dir(al.home.join(".claude/skills"))
        .unwrap()
        .count()
        == 3;
    let left: Vec<_> = (exported.left_out.iter())
        .map(|left| (left.path.replace('\\', "/"), left.reason))
        .collect();
    let mut expected = Vec::new();
    if keeps_case {
        let state = format!("{}/tern/server/userdata", al.home.display());
        expected = [
            format!("{state}/workflows/ship.json"),
            format!("{state}/attachments/t1"),
            "~/.claude/skills/pdf".to_owned(),
            "~/.claude/skills/words/notes".to_owned(),
        ]
        .map(|path| (path, BackupLeftOutReason::Unreadable))
        .to_vec();
    }
    assert_eq!(left, expected);
    assert!(bo.home.join(".claude/skills/PDF/SKILL.md").is_file());
}

#[test]
fn files_deep_in_folders_arrive_and_go_back() {
    // Longer than the 260 characters Windows takes without being asked to, wherever it is.
    let folder = format!(".claude/skills/{}/{}", "a".repeat(120), "b".repeat(120));
    let path = format!("{folder}/SKILL.md");
    let attached = format!("server/userdata/attachments/{}/a.png", "c".repeat(200));
    let al = computer("al", "tern");
    al.write(&path, "al's");
    al.data(&attached, "al's picture");
    let exported = al.export(&format!("{folder}/{}.tern-backup", "d".repeat(80)));
    let exported = exported.unwrap();
    assert!(!exported.path.contains(r"\\?\"), "{}", exported.path);

    let bo = computer("bo", "tern");
    bo.write(&path, "bo's");
    bo.data(&attached, "bo's picture");
    let preview = import(&bo, &exported.path);
    assert_eq!(preview.agents[0].replaces, [bo.path(&path)]);
    let outcome = bo.start().outcome.unwrap();
    assert_eq!(outcome.error, None);
    assert_eq!(bo.read(&path), "al's");
    assert_eq!(bo.read(&format!("tern/{attached}")), "al's picture");
    let kept = Path::new(&outcome.backup).join(path.replace(".claude", "agents/claude"));
    assert_eq!(fs::read_to_string(kept).unwrap(), "bo's");

    let before = bo.everything();
    import(&bo, &exported.path);
    imports::edit_plan(&bo, |plan| {
        let moves = plan["moves"].as_array_mut().unwrap();
        moves.last_mut().unwrap()["from"] = json!("/no/such/file");
    });
    assert!(bo.start().outcome.unwrap().error.is_some());
    imports::same(&bo.everything(), &before);
}

#[test]
fn an_import_goes_onto_another_disk_and_back() {
    let (bo, _) = imports::staged();
    let userdata = bo.base.join("userdata");
    let disk = Disk::at(&userdata);
    let outcome = bo.start().outcome.unwrap();
    assert_eq!(outcome.error, None);
    let attached = userdata.join("attachments");
    assert_eq!(
        fs::read(attached.join("t1/shot.png")).unwrap(),
        [0x89, 1, 2, 3]
    );
    assert!(!attached.join("t9").exists());
    let kept = Path::new(&outcome.backup).join("chats/attachments/t9/a.txt");
    assert_eq!(fs::read_to_string(kept).unwrap(), "mine");
    assert!(userdata.join("workflows/ship.json").is_file());
    drop(disk);

    // The last move cannot be made, after the folders went to the other disk.
    let (bo, before) = imports::staged();
    let _disk = Disk::at(&bo.base.join("userdata"));
    imports::edit_plan(&bo, |plan| {
        let moves = plan["moves"].as_array_mut().unwrap();
        moves.last_mut().unwrap()["from"] = json!("/no/such/file");
    });
    assert!(bo.start().outcome.unwrap().error.is_some());
    imports::same(&bo.everything(), &before);
}

#[test]
fn a_folder_half_way_to_another_disk_goes_back_whole() {
    let copy = |from: &Path, to: &Path| {
        fs::create_dir_all(to.join("t9")).unwrap();
        fs::copy(from.join("t9/a.txt"), to.join("t9/a.txt")).unwrap();
    };
    // Where tern stopped while bo's attachments moved to the backup folder: with the copy half
    // made, with both whole, and with what was here half gone.
    for stopped in 0..3 {
        let (bo, before) = imports::staged();
        let _disk = Disk::at(&bo.base.join("userdata"));
        imports::edit_plan(&bo, |plan| {
            plan["phase"] = json!("applying");
            for step in plan["moves"].as_array_mut().unwrap() {
                let at = |name: &str| step[name].as_str().map(PathBuf::from).unwrap();
                let (to, keep) = (at("to"), at("keep"));
                step["had"] = json!(to.exists());
                if !to.ends_with("attachments") {
                    continue;
                }
                let beside = |path: &Path| path.with_file_name(".tern-moving").join("whole");
                match stopped {
                    0 => fs::create_dir_all(beside(&keep).join("t9")).unwrap(),
                    1 => copy(&to, &keep),
                    _ => {
                        copy(&to, &keep);
                        fs::create_dir_all(beside(&to).join("t9")).unwrap();
                        fs::remove_dir_all(&to).unwrap();
                    }
                }
            }
        });
        let error = bo.start().outcome.unwrap().error.unwrap();
        assert!(error.contains("stopped"), "{error}");
        imports::same(&bo.everything(), &before);
    }
}
