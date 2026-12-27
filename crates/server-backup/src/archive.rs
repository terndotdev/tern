//! The `.tern-backup` file: a gzipped tar whose first entry, `manifest.json`, lists every other
//! one in order with its size and SHA-256. Reading one trusts none of it. Each path must have a
//! place in a backup file ([`places::part`]), each entry must be a plain file and the next one
//! listed, and nothing is unpacked by the tar's own rules.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tern_protocol::backup::{
    BackupAgent, BackupErrorReason as Reason, BackupLeftOut, BackupSection,
};
use tern_server_paths::access;

use crate::places::{self, MANIFEST, Part};
use crate::remap::Style;
use crate::{Failure, disk, of_any_length};

pub const FORMAT: &str = "tern-backup";
/// Goes up when an older tern could not read a file any more.
pub const VERSION: u32 = 1;
const MANIFEST_LIMIT: u64 = 256 * 1024 * 1024;
/// More than any thread history comes to; past it a file is only meant to fill the disk.
const TOTAL_LIMIT: u64 = 1 << 40;
/// More than what pads the end of a tar.
const END_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub created_at: String,
    pub tern_version: String,
    /// The last migration of its database, which this tern's has to match.
    pub migration: i64,
    pub source: Source,
    pub sections: Vec<BackupSection>,
    pub agents: Vec<BackupAgent>,
    /// What stayed behind, by name only.
    pub left_out: Vec<BackupLeftOut>,
    #[serde(default)]
    pub files: Vec<Entry>,
}

/// The computer a file was made on: the folders its paths name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub windows: bool,
    pub home: String,
    /// The server's folder.
    pub base: String,
    /// The app's folders.
    pub config: String,
    pub data: String,
    pub environment_id: String,
}

impl Source {
    /// How the paths of that computer are written.
    pub fn style(&self) -> Style {
        if self.windows {
            Style::Windows
        } else {
            Style::Posix
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
}

impl Manifest {
    pub fn has(&self, part: Part) -> bool {
        match part {
            Part::Section(section) => self.sections.contains(&section),
            Part::Agent(agent) => self.agents.contains(&agent),
        }
    }

    pub fn files_of(&self, part: Part) -> impl Iterator<Item = &Entry> {
        self.files
            .iter()
            .filter(move |file| places::part(&file.path) == Some(part))
    }
}

/// A file to write into the archive.
pub struct Item {
    pub path: String,
    pub content: Content,
    pub executable: bool,
}

pub enum Content {
    Bytes(Vec<u8>),
    File(PathBuf),
}

impl Item {
    pub fn bytes(path: impl Into<String>, bytes: Vec<u8>) -> Self {
        Self {
            path: path.into(),
            content: Content::Bytes(bytes),
            executable: false,
        }
    }

    pub fn file(path: impl Into<String>, file: PathBuf) -> Self {
        Self {
            path: path.into(),
            content: Content::File(file),
            executable: false,
        }
    }

    pub fn size(&self) -> u64 {
        match &self.content {
            Content::Bytes(bytes) => bytes.len() as u64,
            Content::File(file) => file.metadata().map_or(0, |metadata| metadata.len()),
        }
    }

    fn open(&self) -> io::Result<Box<dyn Read + '_>> {
        Ok(match &self.content {
            Content::Bytes(bytes) => Box::new(bytes.as_slice()),
            Content::File(file) => Box::new(BufReader::new(File::open(file)?)),
        })
    }

    fn entry(&self) -> io::Result<Entry> {
        let (size, sha256) = copy_hashed(&mut self.open()?, &mut io::sink())?;
        Ok(Entry {
            path: self.path.clone(),
            size,
            sha256,
            executable: self.executable,
        })
    }
}

/// Copies `from` to `to`, giving how much it was and its SHA-256.
fn copy_hashed(from: &mut dyn Read, to: &mut dyn Write) -> io::Result<(u64, String)> {
    struct Hashed<'a>(&'a mut dyn Write, Sha256);
    impl Write for Hashed<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let written = self.0.write(bytes)?;
            self.1.update(&bytes[..written]);
            Ok(written)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    let mut to = Hashed(to, Sha256::new());
    let size = io::copy(from, &mut to)?;
    let hash = to.1.finalize();
    Ok((
        size,
        hash.iter().map(|byte| format!("{byte:02x}")).collect(),
    ))
}

/// Writes `items` to `to`, which appears whole or not at all and which only the user can read, if
/// the drive can keep it from others. Gives its size.
pub fn write(to: &Path, mut manifest: Manifest, items: &[Item]) -> Result<u64, Failure> {
    for item in items {
        debug_assert!(places::part(&item.path).is_some(), "{}", item.path);
        manifest.files.push(item.entry().map_err(disk(&item.path))?);
    }
    let failed = |error| disk(to)(error);
    let folder = to.parent().unwrap_or(Path::new("."));
    let folder = of_any_length(folder).map_err(failed)?;
    let mut file = tempfile::Builder::new()
        .prefix(".tern-backup-")
        .tempfile_in(&folder)
        .map_err(failed)?;
    // On Windows, whoever reaches the folder reaches a new file in it.
    match access::keep_file_private(file.path()) {
        // Such as a USB stick in exFAT, which many take a backup along on.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {
            tracing::warn!(%error, "others may be able to read the backup file");
        }
        kept => kept.map_err(failed)?,
    }
    let gzip = GzEncoder::new(BufWriter::new(file.as_file_mut()), Compression::default());
    let mut tar = tar::Builder::new(gzip);
    let listed = serde_json::to_vec_pretty(&manifest).map_err(|error| failed(error.into()))?;
    append(
        &mut tar,
        MANIFEST,
        listed.len() as u64,
        false,
        &mut listed.as_slice(),
    )
    .map_err(failed)?;
    for (item, entry) in items.iter().zip(&manifest.files) {
        let mut content = item.open().map_err(disk(&item.path))?;
        append(
            &mut tar,
            &entry.path,
            entry.size,
            entry.executable,
            &mut content,
        )
        .map_err(failed)?;
    }
    tar.into_inner()
        .and_then(GzEncoder::finish)
        .and_then(|buffer| buffer.into_inner().map_err(io::IntoInnerError::into_error))
        .and_then(|file| file.sync_all())
        .map_err(failed)?;
    let to = folder.join(to.file_name().unwrap_or_default());
    let file = file.persist(to).map_err(|error| failed(error.error))?;
    Ok(file.metadata().map_err(failed)?.len())
}

fn append(
    tar: &mut tar::Builder<impl Write>,
    path: &str,
    size: u64,
    executable: bool,
    content: &mut dyn Read,
) -> io::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(size);
    header.set_mode(if executable { 0o700 } else { 0o600 });
    // A file that grew since it was listed must not run into the next entry; one that changed
    // no longer has its hash, which reading the archive would find.
    let mut content = content.take(size);
    tar.append_data(&mut header, path, &mut content)?;
    if content.limit() > 0 {
        return Err(io::Error::other(format!(
            "{path} changed while it was copied. Try again."
        )));
    }
    Ok(())
}

fn damaged(message: impl Into<String>) -> Failure {
    Failure::new(Reason::Damaged, message)
}

/// Reads the file at `from` into the folder `into`, checking every part of it.
pub fn read(from: &Path, into: &Path) -> Result<Manifest, Failure> {
    let file = File::open(from).map_err(disk(from))?;
    let mut archive = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let not_one = |_| Failure::new(Reason::NotABackup, "tern did not write this file");
    let mut entries = archive.entries().map_err(not_one)?;
    let first = entries.next().transpose().map_err(not_one)?;
    let manifest = match first {
        Some(entry) if *entry.path_bytes() == *MANIFEST.as_bytes() => manifest(entry)?,
        _ => return Err(Failure::new(Reason::NotABackup, "it has no manifest")),
    };
    check_files(&manifest)?;
    for listed in &manifest.files {
        let entry = entries
            .next()
            .ok_or_else(|| damaged("the file ends early"))?
            .map_err(|error| damaged(error.to_string()))?;
        if *entry.path_bytes() != *listed.path.as_bytes()
            || entry.header().entry_type() != tar::EntryType::Regular
        {
            let path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
            return Err(unsafe_path(&path));
        }
        extract(
            entry,
            listed,
            &into.join(PathBuf::from_iter(listed.path.split('/'))),
        )?;
    }
    match entries.next() {
        None => {}
        Some(Ok(entry)) => {
            return Err(unsafe_path(&String::from_utf8_lossy(&entry.path_bytes())));
        }
        Some(Err(error)) => return Err(damaged(error.to_string())),
    }
    // The gzip's own check comes after the tar's end.
    let mut rest = archive.into_inner().take(END_LIMIT);
    io::copy(&mut rest, &mut io::sink()).map_err(|error| damaged(error.to_string()))?;
    if rest.limit() == 0 {
        return Err(damaged("the file goes on after its end"));
    }
    Ok(manifest)
}

fn unsafe_path(path: &str) -> Failure {
    Failure::new(
        Reason::Unsafe,
        "the file holds something tern does not take in",
    )
    .about([path.to_owned()])
}

fn manifest(entry: impl Read) -> Result<Manifest, Failure> {
    let mut text = Vec::new();
    entry
        .take(MANIFEST_LIMIT)
        .read_to_end(&mut text)
        .map_err(|error| damaged(error.to_string()))?;
    let value: Value = serde_json::from_slice(&text).map_err(|error| damaged(error.to_string()))?;
    if value["format"] != FORMAT {
        return Err(Failure::new(
            Reason::NotABackup,
            "tern did not write this file",
        ));
    }
    if value["version"].as_u64() != Some(VERSION.into()) {
        let by = value["ternVersion"].as_str().unwrap_or("another version");
        let message = format!("tern {by} wrote it in a format this version does not read");
        return Err(Failure::new(Reason::OtherVersion, message));
    }
    serde_json::from_value(value).map_err(|error| damaged(error.to_string()))
}

/// Refuses paths without a place in a backup file, ones it does not say it holds, and two that
/// would be one file, or a file and its folder, on some computer.
fn check_files(manifest: &Manifest) -> Result<(), Failure> {
    let mut seen = HashSet::new();
    let mut total = 0_u64;
    for file in &manifest.files {
        let listed = places::part(&file.path).is_some_and(|part| manifest.has(part));
        if !listed || !seen.insert(file.path.to_lowercase()) {
            return Err(unsafe_path(&file.path));
        }
        total = total.saturating_add(file.size);
    }
    for path in &seen {
        if path
            .match_indices('/')
            .any(|(at, _)| seen.contains(&path[..at]))
        {
            return Err(unsafe_path(path));
        }
    }
    for (section, needs) in [
        (BackupSection::Server, places::SETTINGS),
        (BackupSection::Chats, places::DATABASE),
    ] {
        if manifest.sections.contains(&section) && !seen.contains(needs) {
            return Err(damaged(format!("it has no {needs}")));
        }
    }
    if total > TOTAL_LIMIT {
        return Err(damaged("it says it holds more than tern takes in"));
    }
    Ok(())
}

fn extract(entry: impl Read, listed: &Entry, to: &Path) -> Result<(), Failure> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).map_err(disk(folder))?;
    }
    let mut file = File::create_new(to).map_err(disk(to))?;
    // Reading and writing fail for different reasons, so they are told apart.
    let mut source = Reading(entry.take(listed.size + 1), None);
    let copied = copy_hashed(&mut source, &mut file);
    if let Some(error) = source.1 {
        return Err(damaged(error.to_string()));
    }
    if copied.map_err(disk(to))? != (listed.size, listed.sha256.clone()) {
        return Err(damaged(format!(
            "{} is not what the manifest lists",
            listed.path
        )));
    }
    Ok(())
}

/// A reader that keeps the error that ended it.
struct Reading<R>(R, Option<io::Error>);

impl<R: Read> Read for Reading<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer).map_err(|error| {
            let told = io::Error::new(error.kind(), error.to_string());
            self.1 = Some(error);
            told
        })
    }
}

#[cfg(test)]
mod tests {
    use tern_server_paths::testing::let_others_in;

    use super::*;
    use crate::places::{ATTACHMENTS, DATABASE, SETTINGS};

    fn listing(files: Vec<Entry>) -> Manifest {
        Manifest {
            format: FORMAT.into(),
            version: VERSION,
            created_at: "2026-12-24T00:00:00Z".into(),
            tern_version: "1".into(),
            migration: 1,
            source: Source {
                windows: false,
                home: "/Users/al".into(),
                base: "/b".into(),
                config: "/c".into(),
                data: "/d".into(),
                environment_id: "e".into(),
            },
            sections: vec![BackupSection::Server],
            agents: Vec::new(),
            left_out: Vec::new(),
            files,
        }
    }

    fn entry(path: &str, content: &[u8]) -> Entry {
        Item::bytes(path, content.to_vec()).entry().unwrap()
    }

    /// An archive as someone else could make one: the entries in `tar`, whatever `listed` says.
    fn crafted(
        listed: &Manifest,
        tar: impl FnOnce(&mut tar::Builder<GzEncoder<File>>),
    ) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.tern-backup");
        let gzip = GzEncoder::new(File::create(&path).unwrap(), Compression::fast());
        let mut builder = tar::Builder::new(gzip);
        let text = serde_json::to_vec(listed).unwrap();
        append(
            &mut builder,
            MANIFEST,
            text.len() as u64,
            false,
            &mut text.as_slice(),
        )
        .unwrap();
        tar(&mut builder);
        builder.into_inner().unwrap().finish().unwrap();
        (dir, path)
    }

    fn refused(archive: &(tempfile::TempDir, PathBuf)) -> Reason {
        let into = archive.0.path().join("into");
        read(&archive.1, &into).unwrap_err().reason
    }

    fn put(tar: &mut tar::Builder<GzEncoder<File>>, path: &str, content: &[u8]) {
        append(tar, path, content.len() as u64, false, &mut &*content).unwrap();
    }

    #[test]
    fn a_file_starts_with_the_list_of_what_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let long = format!("{ATTACHMENTS}/{}/한글.png", "n".repeat(180));
        let mut script = Item::bytes(SETTINGS, b"{}".to_vec());
        script.executable = true;
        let items = [script, Item::bytes(long.as_str(), vec![7; 100_000])];
        let to = dir.path().join("a.tern-backup");
        std::fs::write(&to, "old").unwrap();
        let_others_in(dir.path(), false).unwrap();
        let size = write(&to, listing(Vec::new()), &items).unwrap();
        assert_eq!(size, to.metadata().unwrap().len());
        assert!(access::is_private(&access::open(&to).unwrap()).unwrap());

        let file = flate2::read::GzDecoder::new(File::open(&to).unwrap());
        let mut archive = tar::Archive::new(file);
        let mut found = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = String::from_utf8(entry.path_bytes().into_owned()).unwrap();
            let mut content = Vec::new();
            entry.read_to_end(&mut content).unwrap();
            found.push((path, content));
        }
        assert_eq!(found[0].0, MANIFEST);
        let manifest: Manifest = serde_json::from_slice(&found[0].1).unwrap();
        let listed = |item: &Item| item.entry().unwrap();
        assert_eq!(manifest.files, items.iter().map(listed).collect::<Vec<_>>());
        assert!(manifest.files[0].executable && !manifest.files[1].executable);
        assert_eq!(found[1], (SETTINGS.to_owned(), b"{}".to_vec()));
        assert_eq!(found[2], (long, vec![7; 100_000]));
        // One that cannot be written leaves nothing behind, and what was there as it was.
        let gone = [Item::file(SETTINGS, dir.path().join("gone"))];
        write(&to, listing(Vec::new()), &gone).unwrap_err();
        assert_eq!(size, to.metadata().unwrap().len());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_file_reads_back_as_it_was_written_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let long = format!("{ATTACHMENTS}/{}/한글.png", "n".repeat(180));
        let items = [
            Item::bytes(SETTINGS, b"{}".to_vec()),
            Item::bytes(DATABASE, b"db".to_vec()),
            Item::bytes(long.as_str(), vec![7; 100_000]),
        ];
        let to = dir.path().join("a.tern-backup");
        let mut manifest = listing(Vec::new());
        manifest.sections.push(BackupSection::Chats);
        write(&to, manifest, &items).unwrap();
        let into = dir.path().join("into");
        assert_eq!(read(&to, &into).unwrap().files.len(), 3);
        assert_eq!(std::fs::read(into.join(&long)).unwrap(), vec![7; 100_000]);
        let whole = std::fs::read(&to).unwrap();
        for kept in [whole.len() - 9, whole.len() / 2] {
            std::fs::write(&to, &whole[..kept]).unwrap();
            let into = dir.path().join(format!("cut-{kept}"));
            assert_eq!(read(&to, &into).unwrap_err().reason, Reason::Damaged);
        }
        std::fs::write(&to, "not a backup").unwrap();
        assert_eq!(read(&to, &into).unwrap_err().reason, Reason::NotABackup);
    }

    #[test]
    fn paths_that_lead_out_or_are_not_listed_are_refused() {
        for path in [
            "chats/attachments/../../../evil",
            "/tmp/evil",
            "server/secrets/key.bin",
            // In a section the manifest does not name.
            "app/settings.json",
        ] {
            let archive = crafted(&listing(vec![entry(path, b"x")]), |_| {});
            assert_eq!(refused(&archive), Reason::Unsafe, "{path}");
        }
        let settings = || vec![entry(SETTINGS, b"{}")];
        let twice = crafted(&listing([settings(), settings()].concat()), |_| {});
        assert_eq!(refused(&twice), Reason::Unsafe);
        let mut below = listing(vec![
            entry("chats/attachments/a", b""),
            entry("chats/attachments/A/b", b""),
        ]);
        below.sections.push(BackupSection::Chats);
        assert_eq!(refused(&crafted(&below, |_| {})), Reason::Unsafe);
        let extra = crafted(&listing(settings()), |tar| {
            put(tar, SETTINGS, b"{}");
            put(tar, "chats/attachments/extra", b"x");
        });
        assert_eq!(refused(&extra), Reason::Unsafe);
    }

    #[test]
    fn links_are_refused() {
        for kind in [
            tar::EntryType::Symlink,
            tar::EntryType::Link,
            tar::EntryType::Directory,
        ] {
            let archive = crafted(&listing(vec![entry(SETTINGS, b"")]), |tar| {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(kind);
                header.set_size(0);
                tar.append_link(&mut header, SETTINGS, "/etc/passwd")
                    .unwrap();
            });
            assert_eq!(refused(&archive), Reason::Unsafe, "{kind:?}");
        }
    }

    #[test]
    fn content_that_is_not_what_the_manifest_lists_is_refused() {
        for content in [b"{ }".as_slice(), b"{", b"[]"] {
            let archive = crafted(&listing(vec![entry(SETTINGS, b"{}")]), |tar| {
                put(tar, SETTINGS, content);
            });
            assert_eq!(refused(&archive), Reason::Damaged);
        }
        let missing = crafted(&listing(vec![entry(SETTINGS, b"{}")]), |_| {});
        assert_eq!(refused(&missing), Reason::Damaged);
        let without_settings = crafted(&listing(Vec::new()), |_| {});
        assert_eq!(refused(&without_settings), Reason::Damaged);
        let mut newer = listing(Vec::new());
        newer.version += 1;
        assert_eq!(refused(&crafted(&newer, |_| {})), Reason::OtherVersion);
        newer.format = "zip".into();
        assert_eq!(refused(&crafted(&newer, |_| {})), Reason::NotABackup);
    }
}
