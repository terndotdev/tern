//! The `.tern-backup` file: a gzipped tar whose first entry, `manifest.json`, lists every other
//! one in order with its size and SHA-256.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tern_protocol::backup::{BackupAgent, BackupLeftOut, BackupSection};
use tern_server_paths::access;

use crate::places::{self, MANIFEST};
use crate::{Failure, disk};

pub const FORMAT: &str = "tern-backup";
/// Goes up when an older tern could not read a file any more.
pub const VERSION: u32 = 1;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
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
    let mut file = tempfile::Builder::new()
        .prefix(".tern-backup-")
        .tempfile_in(folder)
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

#[cfg(test)]
mod tests {
    use tern_server_paths::testing::let_others_in;

    use super::*;
    use crate::places::{ATTACHMENTS, SETTINGS};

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
            sections: vec![BackupSection::Server, BackupSection::Chats],
            agents: Vec::new(),
            left_out: Vec::new(),
            files,
        }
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
}
