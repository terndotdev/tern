//! What an export takes along, and writing it.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tern_protocol::backup::{
    BackupAgentSize, BackupErrorReason as Reason, BackupExportInput, BackupExported, BackupFolders,
    BackupLeftOutReason as Why, BackupSection, BackupSectionSize, BackupSize, BackupSurvey,
};
use tern_server_paths::access;
use tern_server_store::{baseline, settings};

use crate::agents::{self, Found};
use crate::archive::{self, Item, Manifest, Source};
use crate::places::{self, AGENTS, ATTACHMENTS, DATABASE, Names, SECTIONS, SETTINGS, WORKFLOWS};
use crate::remap::Style;
use crate::{Backup, Failure, absolute, app, chats, check_folders, disk, now, secrets};

/// Where exports put the database together, in the server's folder.
pub const EXPORTS: &str = "exports";
/// The folder of the Claude accounts' own folders, in the app's data folder.
const PROFILES: &str = "claude-profiles";

fn size(found: &Found) -> BackupSize {
    BackupSize {
        files: found.items.len() as u64,
        bytes: found.items.iter().map(Item::size).sum(),
    }
}

impl Backup {
    /// What there is to take along and how much each part comes to.
    pub fn survey(&self, folders: &BackupFolders) -> Result<BackupSurvey, Failure> {
        check_folders(folders)?;
        let _one = self.lock();
        let mut sections = Vec::new();
        for section in SECTIONS {
            let mut found = Found::default();
            match section {
                BackupSection::App => app::collect(folders, &mut found),
                BackupSection::Server => self.collect_settings(folders, &mut found)?,
                BackupSection::Chats => {
                    self.collect_attachments(&mut found);
                    found.items.push(Item::file(DATABASE, self.database()));
                }
            }
            let size = size(&found);
            sections.push(BackupSectionSize { section, size });
        }
        let mut agents = Vec::new();
        for folder in &AGENTS {
            let size = size(&agents::collect(self.home()?, folder.agent));
            if size.files > 0 {
                let agent = folder.agent;
                agents.push(BackupAgentSize { agent, size });
            }
        }
        Ok(BackupSurvey {
            sections,
            agents,
            running_threads: chats::running(&chats::live(&self.database())?)?,
        })
    }

    pub fn export(&self, input: &BackupExportInput) -> Result<BackupExported, Failure> {
        let to = absolute(&input.path)?;
        check_folders(&input.folders)?;
        let folders = &input.folders;
        let own = [
            self.base.as_path(),
            &self.state(),
            folders.config.as_ref(),
            folders.data.as_ref(),
        ];
        let to = destination(to, &own)?;
        let _one = self.lock();
        let mut sections = input.sections.clone();
        sections.sort();
        sections.dedup();
        let mut chosen_agents = input.agents.clone();
        chosen_agents.sort();
        chosen_agents.dedup();
        if sections.is_empty() && chosen_agents.is_empty() {
            return Err(Failure::new(
                Reason::Nothing,
                "Nothing was chosen to export.",
            ));
        }
        let mut found = Found::default();
        // The snapshot of the database is on the disk the database is on, and goes with this.
        let scratch = self.base.join(EXPORTS);
        access::make_private_all(&scratch).map_err(disk(&scratch))?;
        let scratch = tempfile::tempdir_in(&scratch).map_err(disk(&scratch))?;
        for section in &sections {
            match section {
                BackupSection::App => app::collect(&input.folders, &mut found),
                BackupSection::Server => self.collect_settings(&input.folders, &mut found)?,
                BackupSection::Chats => {
                    let snapshot = scratch.path().join("snapshot.sqlite");
                    for at in chats::snapshot(&chats::live(&self.database())?, &snapshot)? {
                        found.leave(at, Why::Credential);
                    }
                    found.items.push(Item::file(DATABASE, snapshot));
                    // After the snapshot, so everything it names is there.
                    self.collect_attachments(&mut found);
                }
            }
        }
        for agent in &chosen_agents {
            let more = agents::collect(self.home()?, *agent);
            found.items.extend(more.items);
            found.left_out.extend(more.left_out);
        }
        let manifest = Manifest {
            format: archive::FORMAT.to_owned(),
            version: archive::VERSION,
            created_at: now(),
            tern_version: env!("CARGO_PKG_VERSION").to_owned(),
            migration: baseline::ledger().last().map_or(0, |(id, _)| id),
            source: self.source(&input.folders)?,
            sections,
            agents: chosen_agents,
            left_out: found.left_out.clone(),
            files: Vec::new(),
        };
        let bytes = archive::write(&to, manifest, &found.items)?;
        Ok(BackupExported {
            path: input.path.clone(),
            bytes,
            left_out: found.left_out,
        })
    }

    fn source(&self, folders: &BackupFolders) -> Result<Source, Failure> {
        Ok(Source {
            windows: cfg!(windows),
            home: self.home()?.display().to_string(),
            base: self.base.display().to_string(),
            config: folders.config.clone(),
            data: folders.data.clone(),
            environment_id: (self.environment_id)().map_err(disk(&self.base))?,
        })
    }

    fn collect_settings(&self, folders: &BackupFolders, found: &mut Found) -> Result<(), Failure> {
        let path = self.state().join("settings.json");
        let stored = settings::read(&path)
            .map_err(|error| Failure::new(Reason::Disk, format!("{}: {error}", path.display())))?;
        let mut removed = Vec::new();
        let mut clean = secrets::settings(&Value::Object(stored), &mut removed);
        leave_profiles(&mut clean, folders);
        found
            .items
            .push(Item::bytes(SETTINGS, clean.to_string().into_bytes()));
        for at in removed {
            found.leave(format!("settings.json: {at}"), Why::Credential);
        }
        let definitions = self.state().join("workflows");
        let mut taken = Names::default();
        for name in names_in(&definitions) {
            let path = format!("{WORKFLOWS}/{name}");
            let from = definitions.join(&name);
            if places::part(&path).is_none() || !is_file(&from) {
                continue;
            }
            match fs::read(&from) {
                Ok(text) if secrets::holds_credential(&name, &text) => {
                    found.leave(from.display().to_string(), Why::Credential);
                }
                Ok(text) if !taken.has(&name) => {
                    taken.add(&name);
                    found.items.push(Item::bytes(path, text));
                }
                // The name of one that was read differs only in case from another's.
                Ok(_) | Err(_) => found.leave(from.display().to_string(), Why::Unreadable),
            }
        }
        Ok(())
    }

    fn collect_attachments(&self, found: &mut Found) {
        let mut folders = vec![(self.state().join("attachments"), ATTACHMENTS.to_owned())];
        while let Some((folder, path)) = folders.pop() {
            let mut taken = Names::default();
            for name in names_in(&folder) {
                let (from, path) = (folder.join(&name), format!("{path}/{name}"));
                // Links are none of tern's making here.
                let is_folder = (from.symlink_metadata()).is_ok_and(|metadata| metadata.is_dir());
                let is_taken = is_folder || is_file(&from) && places::part(&path).is_some();
                if !is_taken || taken.has(&name) {
                    found.leave(from.display().to_string(), Why::Unreadable);
                    continue;
                }
                taken.add(&name);
                if is_folder {
                    folders.push((from, path));
                } else {
                    found.items.push(Item::file(path, from));
                }
            }
        }
    }
}

/// Where `to` really is, its folder's links followed, unless that is in one of tern's `own`
/// folders: the file would take the place of whatever has its name there.
fn destination(to: &Path, own: &[&Path]) -> Result<PathBuf, Failure> {
    let shown = to.display().to_string();
    let refused = |message| Failure::new(Reason::Folder, message).about([shown.clone()]);
    let (Some(folder), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(refused("Choose a name for the file."));
    };
    let folder = tern_server_paths::canonicalize(folder).map_err(disk(folder))?;
    if own.iter().any(|own| is_in(&folder, own)) {
        return Err(refused("Choose a folder outside of tern's own."));
    }
    Ok(folder.join(name))
}

/// Whether `folder`, a real path, is `own` or in it.
fn is_in(folder: &Path, own: &Path) -> bool {
    // One that is not there holds nothing yet.
    tern_server_paths::canonicalize(own)
        .is_ok_and(|own| folder.ancestors().any(|above| is_same(above, &own)))
}

/// Whether two real paths are one folder. A mount gives a folder a second path that no link
/// shows, such as macOS's `/System/Volumes/Data/Users`.
#[cfg(unix)]
fn is_same(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |path| fs::metadata(path).map(|metadata| (metadata.dev(), metadata.ino()));
    a == b || matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(windows)]
fn is_same(a: &Path, b: &Path) -> bool {
    a == b
}

fn is_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file())
}

/// The names in a folder that text can hold, in order; none when it is not there.
fn names_in(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// Sends Claude back to the user's own folder: the account folder it ran in stays behind.
fn leave_profiles(settings: &mut Value, folders: &BackupFolders) {
    let accounts = app::place(folders, places::APP_ACCOUNTS);
    let own = fs::read(accounts)
        .ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok())
        .and_then(|list| list["defaultHome"].as_str().map(str::to_owned));
    let profiles = Path::new(&folders.data).join(PROFILES);
    let profiles = profiles.display().to_string();
    // `settings["…"]` would add the field where there is none.
    let instances = settings.get_mut("providerInstances");
    let Some(instances) = instances.and_then(Value::as_object_mut) else {
        return;
    };
    for instance in instances.values_mut() {
        let Some(config) = instance.get_mut("config").and_then(Value::as_object_mut) else {
            continue;
        };
        let in_profile = config
            .get("homePath")
            .and_then(Value::as_str)
            .is_some_and(|home| Style::HERE.rest(home, &profiles).is_some());
        if in_profile {
            match &own {
                Some(home) => config.insert("homePath".into(), json!(home)),
                None => config.shift_remove("homePath"),
            };
        }
    }
}
