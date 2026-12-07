//! Bounded terminal history kept for snapshots and persistence.

use std::collections::VecDeque;

use crate::history::{sequence_end, state_after};

const CHUNK_UNITS: usize = 16 * 1024;

struct Chunk {
    text: String,
    lines: usize,
    units: usize,
}

/// The history kept by one terminal, with the same line and byte bounds as upstream.
pub struct History {
    chunks: VecDeque<Chunk>,
    bytes: usize,
    lines: usize,
    max_bytes: usize,
    max_lines: usize,
    sequence_state: u32,
    generation: usize,
    appended_units: usize,
}

/// The on-disk position returned by the previous persistence update.
#[derive(Clone, Copy, Debug)]
pub struct PersistenceCursor {
    generation: usize,
    offset: usize,
    file_bytes: usize,
}

pub struct PersistenceUpdate {
    pub data: String,
    pub append: bool,
    pub cursor: PersistenceCursor,
}

impl History {
    pub fn new(max_lines: usize, max_bytes: usize) -> Self {
        Self {
            chunks: VecDeque::new(),
            bytes: 0,
            lines: 0,
            max_bytes,
            max_lines,
            sequence_state: 0,
            generation: 0,
            appended_units: 0,
        }
    }

    pub fn clear(&mut self) {
        self.generation += 1;
        self.appended_units = 0;
        self.chunks.clear();
        self.bytes = 0;
        self.lines = 0;
        self.sequence_state = 0;
    }

    pub fn append(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.appended_units += text.encode_utf16().count();
        if self.max_bytes == 0 || self.max_lines == 0 {
            self.clear();
            if self.max_bytes != 0 && text.ends_with('\n') {
                self.push("\n");
            }
            return;
        }
        let mut start = 0;
        let mut units = 0;
        for (offset, ch) in text.char_indices() {
            let n = ch.len_utf16();
            if units + n > CHUNK_UNITS {
                self.push(&text[start..offset]);
                self.trim();
                start = offset;
                units = 0;
            }
            units += n;
        }
        self.push(&text[start..]);
        self.trim();
    }

    fn push(&mut self, text: &str) {
        let lines = text.bytes().filter(|b| *b == b'\n').count();
        let units = text.encode_utf16().count();
        self.bytes += text.len();
        self.lines += lines;
        if let Some(last) = self.chunks.back_mut()
            && last.units + units <= CHUNK_UNITS
        {
            last.text.push_str(text);
            last.lines += lines;
            last.units += units;
            return;
        }
        self.chunks.push_back(Chunk {
            text: text.to_owned(),
            lines,
            units,
        });
    }

    fn drop_prefix(&mut self, bytes: usize) {
        let first = self.chunks.front_mut().expect("history has a chunk");
        let removed = &first.text[..bytes];
        let lines = removed.bytes().filter(|b| *b == b'\n').count();
        self.sequence_state = state_after(self.sequence_state, removed);
        self.bytes -= bytes;
        self.lines -= lines;
        first.lines -= lines;
        first.units -= removed.encode_utf16().count();
        if bytes == first.text.len() {
            self.chunks.pop_front();
        } else {
            first.text.drain(..bytes);
        }
    }

    fn trim(&mut self) {
        let trailing_newline = self
            .chunks
            .back()
            .is_some_and(|chunk| chunk.text.ends_with('\n'));
        let mut lines =
            (self.lines + usize::from(!trailing_newline)).saturating_sub(self.max_lines);
        while lines > 0 {
            let first = self.chunks.front().expect("history has a line");
            if first.lines < lines {
                lines -= first.lines;
                self.drop_prefix(first.text.len());
            } else {
                let end = first.text.match_indices('\n').nth(lines - 1).unwrap().0 + 1;
                self.drop_prefix(end);
                lines = 0;
            }
        }
        while self.bytes > self.max_bytes {
            let first = self.chunks.front().expect("history has bytes");
            let excess = self.bytes - self.max_bytes;
            if first.text.len() <= excess {
                self.drop_prefix(first.text.len());
            } else {
                let mut end = excess;
                while !first.text.is_char_boundary(end) {
                    end += 1;
                }
                self.drop_prefix(end);
            }
        }
        while self.sequence_state != 0 && !self.chunks.is_empty() {
            let end = sequence_end(self.sequence_state, &self.chunks.front().unwrap().text);
            self.drop_prefix(end);
        }
    }

    pub fn value(&self) -> String {
        let mut value = String::with_capacity(self.bytes);
        for chunk in &self.chunks {
            value.push_str(&chunk.text);
        }
        value
    }

    /// Append only the output since the last flush when it is still retained and the file stays
    /// bounded. Otherwise replace it with the current history.
    pub fn persistence_update(&self, previous: Option<PersistenceCursor>) -> PersistenceUpdate {
        let mut tail = None;
        if let Some(cursor) = previous
            && cursor.generation == self.generation
            && let Some(mut remaining) = self.appended_units.checked_sub(cursor.offset)
        {
            let mut pieces = Vec::new();
            let mut split_character = false;
            for chunk in self.chunks.iter().rev() {
                if remaining == 0 {
                    break;
                }
                let mut start = chunk.text.len();
                for (offset, ch) in chunk.text.char_indices().rev() {
                    if remaining < ch.len_utf16() {
                        split_character = true;
                        break;
                    }
                    remaining -= ch.len_utf16();
                    start = offset;
                    if remaining == 0 {
                        break;
                    }
                }
                pieces.push(&chunk.text[start..]);
                if split_character {
                    break;
                }
            }
            if remaining == 0 && !split_character {
                tail = Some(pieces.into_iter().rev().collect::<String>());
            }
        }
        let append = tail.as_ref().zip(previous).is_some_and(|(data, cursor)| {
            cursor
                .file_bytes
                .checked_add(data.len())
                .is_some_and(|size| size <= self.max_bytes.saturating_mul(2))
        });
        let data = if append { tail.unwrap() } else { self.value() };
        let file_bytes = if append {
            previous.unwrap().file_bytes + data.len()
        } else {
            data.len()
        };
        PersistenceUpdate {
            data,
            append,
            cursor: PersistenceCursor {
                generation: self.generation,
                offset: self.appended_units,
                file_bytes,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_and_byte_limits_preserve_utf8_and_complete_sequences() {
        let mut history = History::new(2, 20);
        history.append("one\ntwo\nthree");
        assert_eq!(history.value(), "two\nthree");
        history.append("\n한글한글한글한글");
        assert_eq!(history.value(), "한글한글한글");
        let mut history = History::new(20, 8);
        history.append("prefix\x1b[31mhello");
        assert_eq!(history.value(), "hello");
    }
    #[test]
    fn clears_and_handles_empty_limits() {
        let mut history = History::new(0, 20);
        history.append("a\nb\n");
        assert_eq!(history.value(), "\n");
        history.clear();
        assert_eq!(history.value(), "");
        let mut history = History::new(10, 0);
        history.append("test\n");
        assert_eq!(history.value(), "");
    }

    #[test]
    fn drops_continuations_of_trimmed_sequences() {
        for (text, max_bytes, expected) in [
            ("prefix\x1b[31mOK", 6, "OK"),
            ("prefix\x1b]0;HIDDEN\x07OK", 10, "OK"),
            ("prefix\x1b]0;🙂HIDDEN\x07OK", 9, "OK"),
            ("prefix\x1bP🙂HELLO\x1b\\OK", 9, "HELLO\x1b\\OK"),
        ] {
            let mut history = History::new(5_000, max_bytes);
            history.append(text);
            assert_eq!(history.value(), expected);
        }
    }

    #[test]
    fn persistence_appends_then_compacts_and_clear_replaces() {
        let mut history = History::new(3, 64);
        let mut cursor = None;
        let mut disk = String::new();
        let mut compactions = 0;
        for index in 0..100 {
            history.append(&format!("line {index} 名\n"));
            let update = history.persistence_update(cursor);
            if update.append {
                disk.push_str(&update.data);
            } else {
                compactions += 1;
                disk = update.data;
            }
            cursor = Some(update.cursor);
            assert!(disk.len() <= 128);
            let mut restored = History::new(3, 64);
            restored.append(&disk);
            assert_eq!(restored.value(), history.value());
        }
        assert!(1 < compactions && compactions < 50);
        history.clear();
        let update = history.persistence_update(cursor);
        assert!(!update.append);
        assert_eq!(update.data, "");
    }
}
