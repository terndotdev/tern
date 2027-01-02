//! Opening a backup file, saying what it would change, and making what the user chose ready for
//! the next start of the server ([`crate::pending`]).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tern_protocol::backup::{
    BackupAgent, BackupAgentPreview, BackupErrorReason as Reason, BackupFolderMove, BackupFolders,
    BackupImportInput, BackupInspectInput, BackupLeftOutReason, BackupPreview, BackupProject,
    BackupSection, BackupSectionSize, BackupSize, BackupStaged,
};
use tern_server_store::baseline;

use crate::archive::{self, Entry, Manifest, Source};
use crate::missing::Here;
use crate::pending::{self, BACKUPS, IMPORTS, Plan};
use crate::places::{ATTACHMENTS, AgentFolder, DATABASE, Part, SETTINGS, WORKFLOWS};
use crate::relocate;
use crate::remap::{Remap, Style};
use crate::{
    Backup, Failure, absolute, app, chats, check_folders, disk, now, private_folder, secrets,
};

/// The commands of a file that are shown; more than that nobody reads, so their number follows.
const COMMANDS_SHOWN: usize = 100;

/// Where threads without a project have their folders, in the server's folder.
const SCRATCH: &str = "scratch";

/// A backup file the user looks at.
pub struct Opened {
    pub id: String,
    /// Where it was read into: its files, and what was made ready.
    folder: PathBuf,
    folders: BackupFolders,
    manifest: Manifest,
}

impl Opened {
    fn file(&self, path: &str) -> PathBuf {
        let files = self.folder.join("files");
        files.join(PathBuf::from_iter(path.split('/')))
    }

    /// Where one of an agent's files goes, through the user's own link if one is there.
    fn agent_target(&self, home: &Path, agent: BackupAgent, path: &str) -> PathBuf {
        let folder = AgentFolder::of(agent);
        let inside = path.splitn(3, '/').nth(2).unwrap_or_default();
        let to = home
            .join(folder.folder)
            .join(PathBuf::from_iter(inside.split('/')));
        tern_server_paths::canonicalize(&to).unwrap_or(to)
    }

    /// An agent's file with this computer's paths.
    fn agent_file(&self, path: &str, remap: &Remap) -> Result<Vec<u8>, Failure> {
        let file = self.file(path);
        let content = fs::read(&file).map_err(disk(&file))?;
        let changed = std::str::from_utf8(&content)
            .ok()
            .and_then(|text| remap.column(text, path.ends_with(".json")));
        Ok(changed.map_or(content, String::into_bytes))
    }

    /// The files of an agent that are not here as they would be, with where each goes.
    fn agent_changes(
        &self,
        home: &Path,
        agent: BackupAgent,
        remap: &Remap,
    ) -> Result<Vec<Change<'_>>, Failure> {
        let mut changes = Vec::new();
        for entry in self.manifest.files_of(Part::Agent(agent)) {
            let content = self.agent_file(&entry.path, remap)?;
            let to = self.agent_target(home, agent, &entry.path);
            let here = to.symlink_metadata().is_ok();
            if !here || fs::read(&to).ok().as_deref() != Some(content.as_slice()) {
                changes.push(Change {
                    entry,
                    content,
                    to,
                    replaces: here,
                });
            }
        }
        Ok(changes)
    }
}

struct Change<'a> {
    entry: &'a Entry,
    content: Vec<u8>,
    to: PathBuf,
    replaces: bool,
}

fn size<'a>(files: impl Iterator<Item = &'a Entry>) -> BackupSize {
    files.fold(BackupSize::default(), |size, file| BackupSize {
        files: size.files + 1,
        bytes: size.bytes + file.size,
    })
}

impl Backup {
    /// Reads and checks a backup file, and says what taking it in would change.
    pub fn inspect(&self, input: &BackupInspectInput) -> Result<BackupPreview, Failure> {
        let from = absolute(&input.path)?;
        check_folders(&input.folders)?;
        let mut current = self.lock();
        *current = None;
        pending::forget(&self.base)?;
        let id = uuid::Uuid::new_v4().to_string();
        let folder = private_folder(&self.base.join(IMPORTS), &id)?;
        let looked = || {
            let files = private_folder(&folder, "files")?;
            let manifest = archive::read(from, &files)?;
            let opened = Opened {
                id,
                folder: folder.clone(),
                folders: input.folders.clone(),
                manifest,
            };
            let preview = self.preview(&opened)?;
            Ok((opened, preview))
        };
        match looked() {
            Ok((opened, preview)) => {
                *current = Some(opened);
                Ok(preview)
            }
            Err(failure) => {
                pending::forget(&self.base)?;
                Err(failure)
            }
        }
    }

    fn preview(&self, opened: &Opened) -> Result<BackupPreview, Failure> {
        let manifest = &opened.manifest;
        let remap = self.remap(opened, &[])?;
        let (mut projects, mut incoming, mut turned_off) = (Vec::new(), Default::default(), 0);
        let mut scripts = Vec::new();
        if manifest.has(Part::Section(BackupSection::Chats)) {
            let last = baseline::ledger().last().map_or(0, |(id, _)| id);
            if manifest.migration != last {
                let by = &manifest.tern_version;
                let message = format!("tern {by} wrote it, whose database is another version");
                return Err(Failure::new(Reason::OtherVersion, message));
            }
            let database = opened.file(DATABASE);
            let folder = database.parent().unwrap_or(&opened.folder);
            chats::adopt(folder, &private_folder(&opened.folder, "scratch")?)?;
            let database = chats::live(&database)?;
            incoming = chats::contents(&database)?;
            turned_off = chats::automatic(&database)?;
            projects = projects_in(&database, manifest, &remap)?;
            scripts = chats::scripts(&database)?;
        }
        let home = self.home()?;
        let mut agents = Vec::new();
        for agent in &manifest.agents {
            let changes = opened.agent_changes(home, *agent, &remap)?;
            let replaced = changes.iter().filter(|change| change.replaces);
            agents.push(BackupAgentPreview {
                agent: *agent,
                size: size(manifest.files_of(Part::Agent(*agent))),
                replaces: replaced
                    .map(|change| change.to.display().to_string())
                    .collect(),
            });
        }
        let section = |section: &BackupSection| BackupSectionSize {
            section: *section,
            size: size(manifest.files_of(Part::Section(*section))),
        };
        let credential = |reason: BackupLeftOutReason| reason == BackupLeftOutReason::Credential;
        Ok(BackupPreview {
            import_id: opened.id.clone(),
            created_at: manifest.created_at.clone(),
            tern_version: manifest.tern_version.clone(),
            home_from: manifest.source.home.clone(),
            home_to: home.display().to_string(),
            sections: manifest.sections.iter().map(section).collect(),
            agents,
            projects,
            incoming,
            here: chats::contents(&chats::live(&self.database())?)?,
            turned_off,
            commands: commands_in(opened, &scripts, &remap),
            credentials: manifest
                .left_out
                .iter()
                .filter(|left| credential(left.reason))
                .map(|left| left.path.clone())
                .collect(),
        })
    }

    /// Where restored threads without a project get their empty folders: `~/.tern/scratch`
    /// when this computer has a home, else `<base>/scratch`.
    fn scratch_dir(&self) -> PathBuf {
        match self
            .home
            .as_deref()
            .filter(|home| !home.as_os_str().is_empty())
        {
            Some(home) => home.join(".tern").join(SCRATCH),
            None => self.base.join(SCRATCH),
        }
    }

    /// `<base>/scratch`, when the backup was made on this server and that folder is still here.
    fn earlier_scratch(&self, source: &Source) -> Option<PathBuf> {
        let same = source.style() == Style::HERE
            && Style::HERE.rest(&source.base, &self.base.display().to_string()) == Some("");
        let folder = self.base.join(SCRATCH);
        (same && folder.is_dir()).then_some(folder)
    }

    /// Where the file's folders are on this computer: the projects where the user says, and
    /// tern's folders and the home folder where they are here.
    fn remap(&self, opened: &Opened, projects: &[BackupFolderMove]) -> Result<Remap, Failure> {
        let source = &opened.manifest.source;
        let mut remap = Remap::new(source.style(), Style::HERE);
        for project in projects {
            remap.folder(&project.from, &project.to);
        }
        // Threads without a project go on in `~/.tern/scratch` here, whichever of the two places
        // they worked in. Only on the computer the backup came from do the earlier ones stay,
        // since the files they made are still there. A project made from such a thread goes
        // where the user says, as its folder is the longer one.
        let here_scratch = self.scratch_dir().display().to_string();
        if self.earlier_scratch(source).is_none() {
            remap.folder(
                &join_style(&source.base, SCRATCH, source.style()),
                &here_scratch,
            );
        }
        if !source.home.is_empty() {
            remap.folder(
                &join_style(
                    &join_style(&source.home, ".tern", source.style()),
                    SCRATCH,
                    source.style(),
                ),
                &here_scratch,
            );
        }
        remap.folder(&source.base, &self.base.display().to_string());
        remap.folder(&source.data, &opened.folders.data);
        remap.folder(&source.config, &opened.folders.config);
        remap.folder(&source.home, &self.home()?.display().to_string());
        let here = (self.environment_id)().map_err(disk(&self.base))?;
        remap.id(&source.environment_id, &here);
        Ok(remap)
    }

    /// Makes what the user chose ready and has the next start of the server take it in. Nothing
    /// that is in use changes before that.
    pub fn import(&self, input: &BackupImportInput) -> Result<BackupStaged, Failure> {
        let opened = self.lock();
        let opened = opened
            .as_ref()
            .filter(|opened| opened.id == input.import_id)
            .ok_or_else(|| Failure::new(Reason::Expired, "Open the backup file again."))?;
        // This choice takes the place of one made before, which may have shared its files.
        pending::unstage(&self.base)?;
        let chosen = |part: Part| {
            opened.manifest.has(part)
                && match part {
                    Part::Section(section) => input.sections.contains(&section),
                    Part::Agent(agent) => input.agents.contains(&agent),
                }
        };
        let sections: Vec<BackupSection> = (opened.manifest.sections.iter().copied())
            .filter(|section| chosen(Part::Section(*section)))
            .collect();
        let agents: Vec<BackupAgent> = (opened.manifest.agents.iter().copied())
            .filter(|agent| chosen(Part::Agent(*agent)))
            .collect();
        if sections.is_empty() && agents.is_empty() {
            return Err(Failure::new(
                Reason::Nothing,
                "Nothing was chosen to import.",
            ));
        }
        // The restart that takes it in would cut them off.
        chats::refuse_running(&chats::live(&self.database())?)?;
        for project in &input.projects {
            if !absolute(&project.to)?.is_dir() {
                let message = format!("{} is not a folder.", project.to);
                return Err(Failure::new(Reason::Folder, message).about([project.to.clone()]));
            }
        }
        let remap = self.remap(opened, &input.projects)?;
        let ready = opened.folder.join("ready");
        relocate::remove(&ready).map_err(disk(&ready))?;
        let ready = private_folder(&opened.folder, "ready")?;
        let time = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        let name = format!("{time}-{}", opened.id.split('-').next().unwrap_or_default());
        let mut plan = Plan::new(&opened.id, self.base.join(BACKUPS).join(name));
        for section in &sections {
            match section {
                BackupSection::App => {
                    let server_too = sections.contains(&BackupSection::Server);
                    ready_app(opened, &remap, &self.here()?, &ready, server_too, &mut plan)?;
                }
                BackupSection::Server => self.ready_settings(opened, &remap, &ready, &mut plan)?,
                BackupSection::Chats => self.ready_chats(opened, &remap, &ready, &mut plan)?,
            }
        }
        self.ready_agents(opened, &agents, input, &remap, &ready, &mut plan)?;
        plan.stage(&self.base)?;
        Ok(BackupStaged {
            import_id: opened.id.clone(),
            backup: plan.backup().display().to_string(),
        })
    }

    fn here(&self) -> Result<Here<'_>, Failure> {
        Ok(Here {
            home: self.home()?,
            style: Style::HERE,
        })
    }

    fn ready_settings(
        &self,
        opened: &Opened,
        remap: &Remap,
        ready: &Path,
        plan: &mut Plan,
    ) -> Result<(), Failure> {
        // Cleaned again, so a file someone else made cannot claim a secret this computer keeps.
        let text = read(&opened.file(SETTINGS))?;
        let stored: Value = serde_json::from_slice(&text).map_err(damaged(SETTINGS))?;
        let mut settings = secrets::settings(&stored, &mut Vec::new());
        remap.json(&mut settings);
        self.here()?.forget_missing(&mut settings);
        let from = write(ready, SETTINGS, settings.to_string().as_bytes())?;
        plan.put(Some(from), self.state().join("settings.json"), SETTINGS);
        // As they are, since their approvals are for exactly this text.
        let workflows = Some(opened.file(WORKFLOWS)).filter(|folder| folder.is_dir());
        plan.put(workflows, self.state().join("workflows"), WORKFLOWS);
        Ok(())
    }

    fn ready_chats(
        &self,
        opened: &Opened,
        remap: &Remap,
        ready: &Path,
        plan: &mut Plan,
    ) -> Result<(), Failure> {
        // A copy, so the user can go back and choose other folders.
        let from = place(ready, DATABASE)?;
        fs::copy(opened.file(DATABASE), &from).map_err(disk(&from))?;
        chats::settle(&from, remap, &now())?;
        shared_folder(&opened.file(DATABASE), &from)?;
        // Each thread without a project works in a folder of its own, which stayed behind. No
        // agent starts in one that is not there, so it gets an empty one.
        let scratch = self.scratch_dir();
        let earlier = self
            .earlier_scratch(&opened.manifest.source)
            .filter(|earlier| *earlier != scratch);
        let places = [
            Some((scratch, SCRATCH)),
            earlier.map(|it| (it, "scratch-earlier")),
        ];
        for (scratch, kept) in places.into_iter().flatten() {
            let shown = scratch.display().to_string();
            for name in chats::folders_in(&chats::live(&from)?, &shown, Style::HERE)? {
                let to = scratch.join(&name);
                if !to.exists() {
                    let empty = private_folder(ready, &format!("{kept}-{name}"))?;
                    plan.put(Some(empty), to, &format!("{kept}/{name}"));
                }
            }
        }
        let to = self.database();
        for end in ["-wal", "-shm"] {
            let beside = PathBuf::from(format!("{}{end}", to.display()));
            plan.put(None, beside, &format!("{DATABASE}{end}"));
        }
        plan.put_database(from, to, DATABASE);
        let attachments = Some(opened.file(ATTACHMENTS)).filter(|folder| folder.is_dir());
        plan.put(attachments, self.state().join("attachments"), ATTACHMENTS);
        Ok(())
    }

    fn ready_agents(
        &self,
        opened: &Opened,
        agents: &[BackupAgent],
        input: &BackupImportInput,
        remap: &Remap,
        ready: &Path,
        plan: &mut Plan,
    ) -> Result<(), Failure> {
        let mut unasked = Vec::new();
        for agent in agents {
            for change in opened.agent_changes(self.home()?, *agent, remap)? {
                let shown = change.to.display().to_string();
                if change.replaces && !input.replaces.contains(&shown) {
                    unasked.push(shown);
                    continue;
                }
                let above = change.to.ancestors().skip(1).find(|above| above.exists());
                if let Some(file) = above.filter(|above| !above.is_dir()) {
                    let file = file.display().to_string();
                    let message = format!("{file} is a file here and a folder in the backup.");
                    return Err(Failure::new(Reason::Folder, message).about([file]));
                }
                let from = write(ready, &change.entry.path, &change.content)?;
                if change.entry.executable {
                    make_executable(&from).map_err(disk(&from))?;
                }
                plan.put(Some(from), change.to, &change.entry.path);
            }
        }
        if unasked.is_empty() {
            return Ok(());
        }
        let message = "It would replace files on this computer that nobody agreed to replace.";
        Err(Failure::new(Reason::Replaces, message).about(unasked))
    }
}

fn ready_app(
    opened: &Opened,
    remap: &Remap,
    here: &Here<'_>,
    ready: &Path,
    server_too: bool,
    plan: &mut Plan,
) -> Result<(), Failure> {
    for path in app::FILES {
        let to = app::place(&opened.folders, path);
        let file = opened.file(path);
        if !file.exists() {
            // The accounts signed in here do not go for nothing.
            if path != crate::places::APP_ACCOUNTS {
                plan.put(None, to, path);
            }
            continue;
        }
        let mut value = app::clean(path, &read(&file)?, &mut Vec::new()).ok_or_else(|| {
            Failure::new(Reason::Damaged, format!("{path} is not what tern writes"))
        })?;
        remap.json(&mut value);
        if path == crate::places::APP_SETTINGS {
            app::forget_missing_tools(&mut value, here);
        }
        if path == crate::places::APP_ACCOUNTS {
            let here = fs::read(&to).ok();
            let here = here.and_then(|text| serde_json::from_slice(&text).ok());
            value = app::join_accounts(value, &here.unwrap_or_default(), server_too);
        }
        let from = write(ready, path, value.to_string().as_bytes())?;
        plan.put(Some(from), to, path);
    }
    Ok(())
}

/// Joins `child` to `folder` with `style`'s separator.
fn join_style(folder: &str, child: &str, style: Style) -> String {
    let sep = match style {
        Style::Posix => '/',
        Style::Windows => '\\',
    };
    let trimmed = folder.trim_end_matches(['/', '\\']);
    format!("{trimmed}{sep}{child}")
}

/// The projects of the file but for the one tern keeps threads without a project in.
/// Projects promoted from a scratch thread live *inside* scratch and are ordinary projects,
/// so only the scratch root itself (`<base>/scratch` or `~/.tern/scratch`) is left out.
fn projects_in(
    database: &rusqlite::Connection,
    manifest: &Manifest,
    remap: &Remap,
) -> Result<Vec<BackupProject>, Failure> {
    let source = &manifest.source;
    let style = source.style();
    let former_scratch = join_style(&source.base, SCRATCH, style);
    let home_scratch = (!source.home.is_empty())
        .then(|| join_style(&join_style(&source.home, ".tern", style), SCRATCH, style));
    let is_no_project = |folder: &str| {
        style.rest(folder, &former_scratch) == Some("")
            || home_scratch
                .as_deref()
                .is_some_and(|root| style.rest(folder, root) == Some(""))
    };
    let projects = chats::projects(database)?.into_iter();
    let shown = projects
        .filter(|(_, from)| !is_no_project(from))
        .map(|(title, from)| {
            let to = remap.text(&from).unwrap_or_else(|| from.clone());
            BackupProject {
                title,
                exists: Path::new(&to).is_dir(),
                from,
                to,
            }
        });
    Ok(shown.collect())
}

/// Refuses two projects in one folder, which had one each where the file was made.
fn shared_folder(before: &Path, after: &Path) -> Result<(), Failure> {
    let before = chats::projects(&chats::live(before)?)?;
    let after = chats::projects(&chats::live(after)?)?;
    let mut known: BTreeMap<&str, &str> = BTreeMap::new();
    // Both lists are in the same order, by title and id.
    for ((_, from), (title, to)) in before.iter().zip(&after) {
        if known.insert(to, from).is_some_and(|other| other != from) {
            let message = format!("{title} and another project would share {to}.");
            return Err(Failure::new(Reason::Folder, message).about([to.clone()]));
        }
    }
    Ok(())
}

/// The commands the file has tern and the agents run, as they will be here: hooks, MCP servers
/// and the projects' `scripts`.
fn commands_in(opened: &Opened, scripts: &[Value], remap: &Remap) -> Vec<String> {
    let mut commands = Vec::new();
    for scripts in scripts {
        collect_commands(scripts, &mut commands);
    }
    for entry in &opened.manifest.files {
        let Ok(text) = fs::read(opened.file(&entry.path)) else {
            continue;
        };
        let names: Vec<&str> = entry.path.split('/').collect();
        if let ["server", "settings.json"] | ["agents", _, _] = names[..]
            && let Some(value) = secrets::fields(&entry.path, &text)
        {
            collect_commands(&value, &mut commands);
        }
    }
    for command in &mut commands {
        if let Some(here) = remap.text(command) {
            *command = here;
        }
    }
    commands.sort();
    commands.dedup();
    if commands.len() > COMMANDS_SHOWN {
        let more = commands.split_off(COMMANDS_SHOWN).len();
        commands.push(format!("… (+{more})"));
    }
    commands
}

fn collect_commands(value: &Value, commands: &mut Vec<String>) {
    match value {
        Value::Array(items) => items
            .iter()
            .for_each(|item| collect_commands(item, commands)),
        Value::Object(fields) => {
            let words = |field: &Value| match field {
                Value::String(text) => vec![text.clone()],
                Value::Array(items) => (items.iter())
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            for (name, field) in fields {
                let mut command = words(field);
                if !names_command(name) || command.concat().is_empty() {
                    collect_commands(field, commands);
                    continue;
                }
                command.extend(fields.get("args").map(words).unwrap_or_default());
                commands.push(command.join(" "));
            }
        }
        _ => {}
    }
}

/// Whether tern or a CLI runs what a field of this name holds: `command`, `apiKeyHelper` or
/// Codex's `notify`.
fn names_command(name: &str) -> bool {
    const ALSO: [&str; 3] = ["notify", "awsauthrefresh", "awscredentialexport"];
    let name = name.to_ascii_lowercase();
    name.ends_with("command") || name.ends_with("helper") || ALSO.contains(&name.as_str())
}

fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    fs::read(path).map_err(disk(path))
}

fn damaged(path: &str) -> impl Fn(serde_json::Error) -> Failure {
    move |error| Failure::new(Reason::Damaged, format!("{path}: {error}"))
}

/// Where `path` of a backup file is in `folder`, with the folders above it made.
fn place(folder: &Path, path: &str) -> Result<PathBuf, Failure> {
    let to = folder.join(PathBuf::from_iter(path.split('/')));
    if let Some(above) = to.parent() {
        fs::create_dir_all(above).map_err(disk(above))?;
    }
    Ok(to)
}

fn write(folder: &Path, path: &str, content: &[u8]) -> Result<PathBuf, Failure> {
    let to = place(folder, path)?;
    fs::write(&to, content).map_err(disk(&to))?;
    Ok(to)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(windows)]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}
