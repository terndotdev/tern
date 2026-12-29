//! Reads a recording of `tern-protocol`'s and decodes it as the client does,
//! for the benchmarks that apply what a server sent: `tern-core/shell` and
//! `tern-conversation/conversation`, which measure [`Recording::decode`]. When it
//! decodes another way, raise the versions of both.

use std::fmt::Display;
use std::path::Path;

use serde_json::Value;
use tern_protocol::rpc::{ServerMessage, decode_frame};

/// The frames a server sent on one stream.
pub struct Recording {
    /// The file, from the repository's root, spelled the same on every system.
    pub path: String,
    frames: Vec<String>,
}

impl Recording {
    /// Reads the recording called `name`.
    pub fn read(name: &str) -> Result<Self, String> {
        let path = format!("crates/protocol/tests/fixtures/{name}.jsonl");
        // Every crate's folder is two below the repository's root.
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(&path);
        let text = std::fs::read_to_string(&file).map_err(|error| format!("{path}: {error}"))?;
        Ok(Self {
            path,
            frames: text.lines().map(str::to_owned).collect(),
        })
    }

    pub fn bytes(&self) -> usize {
        self.frames.iter().map(String::len).sum()
    }

    pub fn frames(&self) -> usize {
        self.frames.len()
    }

    /// Decodes every frame and hands the value of each stream item in it to
    /// `take`, in order.
    pub fn decode(
        &self,
        mut take: impl FnMut(Value) -> serde_json::Result<()>,
    ) -> Result<(), String> {
        for (index, frame) in self.frames.iter().enumerate() {
            let problem =
                |problem: &dyn Display| format!("{}: line {}: {problem}", self.path, index + 1);
            for message in decode_frame(frame).map_err(|error| problem(&error))? {
                let ServerMessage::Chunk { values, .. } = message else {
                    return Err(problem(&format!("expected a chunk, got {message:?}")));
                };
                for value in values {
                    take(value).map_err(|error| problem(&error))?;
                }
            }
        }
        Ok(())
    }
}
