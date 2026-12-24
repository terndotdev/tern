//! The folder with a file for each definition, `<name>.json`, which people and agents write
//! through tern or by hand. What is in one is only ever a draft: an approval is in the database
//! ([`super::records`]), so no edit of a file approves it.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use super::format::{self, Definition};

/// How much of a file is read. A definition is shorter however it is laid out.
const FILE_LIMIT: u64 = 1024 * 1024;

/// What the file of a definition holds.
#[derive(Debug, Clone, PartialEq)]
pub enum Draft {
    Usable(Box<Definition>),
    /// What is wrong with it, and what names its text.
    Invalid {
        hash: String,
        why: String,
    },
}

impl Draft {
    pub fn hash(&self) -> &str {
        match self {
            Self::Usable(definition) => &definition.hash,
            Self::Invalid { hash, .. } => hash,
        }
    }
}

#[derive(Clone)]
pub struct Folder {
    path: Arc<PathBuf>,
    /// Held while a definition is read and changed, so no two changes pass each other.
    changing: Arc<Mutex<()>>,
}

impl Folder {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path: Arc::new(path),
            changing: Arc::default(),
        }
    }

    /// Keeps every other change of a definition out until it is dropped.
    pub fn change(&self) -> MutexGuard<'_, ()> {
        // It guards the files, which are each written whole, so nothing is left half done.
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the definition `name` is, whose name was checked ([`format::is_name`]).
    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(format!("{name}.json"))
    }

    /// The names of the definitions in the folder, in order. A file whose name cannot name one is
    /// left alone.
    pub fn names(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&*self.path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry?.file_name().into_string().unwrap_or_default();
            if let Some(name) = name.strip_suffix(".json")
                && format::is_name(name)
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// What the file of `name` holds, `None` when there is none. One that cannot be read says so
    /// and keeps none of the others back.
    pub fn read(&self, name: &str) -> Option<Draft> {
        let bytes = match self.bytes(name) {
            Err(error) if is_missing(&error) => return None,
            Err(error) => Err(format!("its file could not be read: {error}.")),
            Ok(bytes) if bytes.len() as u64 > FILE_LIMIT => {
                Err(format!("its file is longer than {FILE_LIMIT} bytes."))
            }
            Ok(bytes) => Ok(bytes),
        };
        let text = bytes.as_deref().map(String::from_utf8_lossy);
        let text = text.unwrap_or_default().into_owned();
        let definition = bytes.and_then(|bytes| {
            let content: Value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("its file is no JSON: {error}."))?;
            let definition = format::read(content)?;
            if definition.name != name {
                return Err(format!(
                    "it is named {}, and its file {name}.json. Give both one name.",
                    definition.name
                ));
            }
            Ok(definition)
        });
        Some(match definition {
            Ok(definition) => Draft::Usable(Box::new(definition)),
            Err(why) => Draft::Invalid {
                hash: format::digest(&text),
                why,
            },
        })
    }

    /// The file's bytes, up to one more than it may have. Only a file in the folder itself is
    /// read: a link could lead to one that is nobody's definition.
    fn bytes(&self, name: &str) -> io::Result<Vec<u8>> {
        let path = self.file(name);
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(io::Error::other("it is no regular file"));
        }
        let mut bytes = Vec::new();
        let file = fs::File::open(&path)?;
        file.take(FILE_LIMIT + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Writes the definition to its file, whole or not at all.
    pub fn write(&self, definition: &Definition) -> io::Result<()> {
        fs::create_dir_all(&*self.path)?;
        let mut text = serde_json::to_string_pretty(&definition.content)?;
        text.push('\n');
        let mut file = tempfile::NamedTempFile::new_in(&*self.path)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(self.file(&definition.name))?;
        Ok(())
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.file(name)) {
            Err(error) if is_missing(&error) => Ok(()),
            removed => removed,
        }
    }
}

/// Whether there is no such file, also when what should be its folder is none. Saving one there
/// then says so.
fn is_missing(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}
