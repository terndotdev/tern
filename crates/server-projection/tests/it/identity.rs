//! Rust's repository identities, checked byte for byte against what
//! upstream's own `RepositoryIdentityResolver` gave the same folders
//! (`fixtures/record-repository-identities.ts`).
//!
//! Each case's folders are rebuilt from its recorded steps. Every git and ssh
//! child runs with HOME and git's global config in the scratch folder and
//! the system config off, and ssh is the recorder's fake, which prints canned
//! `ssh -G` output, so nothing reads the developer's configuration.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use serde_json::Value;
use tern_server_paths::testing::link;
use tern_server_projection::identity::{self, Identity, Tools};

const RECORDED: &str = include_str!("../fixtures/repository-identities.json");

/// Why a case is Unsure in Rust even before any refine: its remotes are not ASCII.
const NON_ASCII: &str = "Rust reads only ASCII remotes";

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    steps: Vec<Step>,
    cwd: Option<String>,
    #[serde(default)]
    ssh: serde_json::Map<String, Value>,
    unsure: Option<String>,
    identity: Value,
    refined: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Step {
    Git(Vec<String>),
    Write(String, String),
    Mkdir(String),
    Symlink(String, String),
}

const FAKE_SSH: &str = r#"#!/bin/sh
# Stands in for ssh: prints canned `ssh -G` output and never connects.
if [ "$1" = "-G" ] && [ -f "$FAKE_SSH_DIR/$2" ]; then cat "$FAKE_SSH_DIR/$2"; exit 0; fi
echo "fake ssh: nothing canned for $*" >&2
exit 255
"#;

struct Scratch {
    _dir: tempfile::TempDir,
    cases: PathBuf,
    tools: Tools,
}

impl Scratch {
    fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        // Git prints real paths, and macOS's temporary folder is behind a symlink.
        let base = tern_server_files::canonicalize(dir.path())?;
        let (cases, ssh_dir, home) = (base.join("cases"), base.join("ssh"), base.join("home"));
        for folder in [&cases, &ssh_dir, &home] {
            std::fs::create_dir_all(folder)?;
        }
        let gitconfig = base.join("gitconfig");
        std::fs::write(&gitconfig, "")?;
        let ssh = tern_server_stand_ins::write(&base, "ssh-fake", FAKE_SSH)?;
        let set =
            |key: &str, value: &Path| (OsString::from(key), Some(value.as_os_str().to_owned()));
        let mut env = vec![
            set("HOME", &home),
            set("XDG_CONFIG_HOME", &home.join(".config")),
            set("GIT_CONFIG_GLOBAL", &gitconfig),
            set("FAKE_SSH_DIR", &ssh_dir),
            (
                OsString::from("GIT_CONFIG_NOSYSTEM"),
                Some(OsString::from("1")),
            ),
        ];
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_CONFIG_COUNT",
        ] {
            env.push((OsString::from(name), None));
        }
        Ok(Self {
            _dir: dir,
            cases,
            tools: Tools {
                git: PathBuf::from("git"),
                ssh,
                env,
            },
        })
    }

    fn build(&self, case: &Case) -> Result<PathBuf, Error> {
        let dir = self.cases.join(&case.name);
        std::fs::create_dir_all(&dir)?;
        let ssh_dir = self.cases.parent().ok_or("missing parent")?.join("ssh");
        for (target, output) in &case.ssh {
            std::fs::write(
                ssh_dir.join(target),
                output.as_str().ok_or("missing SSH output")?,
            )?;
        }
        for step in &case.steps {
            match step {
                Step::Git(args) => {
                    let mut git = Command::new("git");
                    git.args(args).current_dir(&dir);
                    for (key, value) in &self.tools.env {
                        match value {
                            Some(value) => git.env(key, value),
                            None => git.env_remove(key),
                        };
                    }
                    let output = git.output()?;
                    assert!(
                        output.status.success(),
                        "{}: git {args:?}: {output:?}",
                        case.name
                    );
                }
                Step::Write(path, content) => {
                    let path = dir.join(path);
                    std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
                    std::fs::write(path, content)?;
                }
                Step::Mkdir(path) => std::fs::create_dir_all(dir.join(path))?,
                Step::Symlink(target, path) => {
                    link(&dir.join(target), &dir.join(path))?;
                }
            }
        }
        Ok(dir.join(case.cwd.as_deref().unwrap_or("repo")))
    }

    /// The recorded JSON with this scratch folder in place of `<root>`, as Git writes it.
    fn expected(&self, recorded: &Value) -> Result<String, Error> {
        let root = self.cases.to_str().ok_or("non-UTF-8 scratch path")?;
        let root = root.replace(std::path::MAIN_SEPARATOR, "/");
        Ok(serde_json::to_string(recorded)?.replace("<root>", &root))
    }
}

fn written(identity: &Identity) -> serde_json::Result<String> {
    Ok(match identity {
        Identity::None => "null".to_owned(),
        Identity::Found(map) => serde_json::to_string(map)?,
        Identity::Unsure => "Unsure".to_owned(),
    })
}

#[test]
fn identities_match_upstreams_byte_for_byte() {
    let cases: Vec<Case> = serde_json::from_str(RECORDED).unwrap();
    assert!(cases.len() >= 30, "only {} cases", cases.len());

    // Each case waits on several programs in turn, so a few go side by side.
    let failures: Vec<String> = std::thread::scope(|scope| {
        let parts: Vec<_> = cases
            .chunks(cases.len().div_ceil(8))
            .map(|part| scope.spawn(|| differences(part)))
            .collect();
        let each = parts
            .into_iter()
            .flat_map(|part| part.join().unwrap().unwrap());
        each.collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Where Rust's identities of `cases` are not what upstream's were.
fn differences(cases: &[Case]) -> Result<Vec<String>, Error> {
    let scratch = Scratch::new()?;
    let mut failures = Vec::new();
    for case in cases {
        let cwd = scratch.build(case)?;
        let root = identity::root(
            &scratch.tools,
            cwd.to_str().ok_or("non-UTF-8 scratch path")?,
        );
        let (unrefined, refined) = match &root {
            Some(root) => (
                identity::unrefined(&scratch.tools, root),
                identity::identity(&scratch.tools, root),
            ),
            None => (Identity::None, Identity::None),
        };
        let non_ascii = case
            .unsure
            .as_deref()
            .is_some_and(|why| why.starts_with(NON_ASCII));
        let expected_unrefined = if non_ascii {
            "Unsure".to_owned()
        } else {
            scratch.expected(&case.identity)?
        };
        let expected_refined = if case.unsure.is_some() {
            "Unsure".to_owned()
        } else {
            scratch.expected(&case.refined)?
        };
        if written(&unrefined)? != expected_unrefined {
            failures.push(format!(
                "{} (resolved):\n  upstream {expected_unrefined}\n  rust     {}",
                case.name,
                written(&unrefined)?
            ));
        }
        if written(&refined)? != expected_refined {
            failures.push(format!(
                "{} (refined):\n  upstream {expected_refined}\n  rust     {}",
                case.name,
                written(&refined)?
            ));
        }
    }
    Ok(failures)
}
