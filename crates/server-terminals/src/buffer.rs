//! Bounded terminal history kept for snapshots and persistence.

use std::collections::VecDeque;

use crate::history::{sequence_end, state_after};

const CHUNK_UNITS: usize = 16 * 1024;

struct Chunk {
    text: String,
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
            last.units += units;
            return;
        }
        self.chunks.push_back(Chunk {
            text: text.to_owned(),
            units,
        });
    }

    fn trim(&mut self) {
        let trailing_newline = self
            .chunks
            .back()
            .is_some_and(|chunk| chunk.text.ends_with('\n'));
        let mut lines_to_drop =
            (self.lines + usize::from(!trailing_newline)).saturating_sub(self.max_lines);
        while let Some(first) = self.chunks.front_mut() {
            // Cut whole lines first, then enforce the byte limit, then finish any
            // control sequence the cut entered. Each cut ends on a UTF-8 boundary.
            let end = if lines_to_drop > 0 {
                // The line may continue into the next chunk.
                first
                    .text
                    .match_indices('\n')
                    .nth(lines_to_drop - 1)
                    .map_or(first.text.len(), |(offset, _)| offset + 1)
            } else if self.bytes > self.max_bytes {
                first.text.ceil_char_boundary(self.bytes - self.max_bytes)
            } else if self.sequence_state != 0 {
                sequence_end(self.sequence_state, &first.text)
            } else {
                break;
            };

            let removed = &first.text[..end];
            let lines = removed.bytes().filter(|b| *b == b'\n').count();
            self.sequence_state = state_after(self.sequence_state, removed);
            self.bytes -= end;
            self.lines -= lines;
            lines_to_drop = lines_to_drop.saturating_sub(lines);
            if end == first.text.len() {
                self.chunks.pop_front();
            } else {
                first.units -= removed.encode_utf16().count();
                first.text.drain(..end);
            }
        }
    }

    pub fn value(&self) -> String {
        let mut value = String::with_capacity(self.bytes);
        for chunk in &self.chunks {
            value.push_str(&chunk.text);
        }
        value
    }

    /// A cursor counts UTF-16 units. A missing prefix or a cut inside a
    /// surrogate pair requires replacing the log instead of appending a partial tail.
    fn retained_tail(&self, mut remaining: usize) -> Option<String> {
        let mut pieces = Vec::new();
        for chunk in self.chunks.iter().rev() {
            if remaining == 0 {
                break;
            }
            let mut start = chunk.text.len();
            for (offset, ch) in chunk.text.char_indices().rev() {
                remaining = remaining.checked_sub(ch.len_utf16())?;
                start = offset;
                if remaining == 0 {
                    break;
                }
            }
            pieces.push(&chunk.text[start..]);
        }
        (remaining == 0).then(|| pieces.into_iter().rev().collect())
    }

    /// Append only the output since the last flush when it is still retained and the file stays
    /// bounded. Otherwise replace it with the current history.
    pub fn persistence_update(&self, previous: Option<PersistenceCursor>) -> PersistenceUpdate {
        let (data, append, file_bytes) = if let Some(cursor) = previous
            && cursor.generation == self.generation
            && let Some(remaining) = self.appended_units.checked_sub(cursor.offset)
            && let Some(tail) = self.retained_tail(remaining)
            && let Some(size) = cursor.file_bytes.checked_add(tail.len())
            && size <= self.max_bytes.saturating_mul(2)
        {
            (tail, true, size)
        } else {
            (self.value(), false, self.bytes)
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
    fn trims_a_line_across_chunks_and_keeps_utf16_offsets() {
        let mut history = History::new(2, CHUNK_UNITS * 2);
        history.append("old\n");
        let cursor = history.persistence_update(None).cursor;
        let tail = format!("{}🙂\n한", "x".repeat(CHUNK_UNITS - 1));
        history.append(&tail);
        assert_eq!(history.value(), tail);
        let update = history.persistence_update(Some(cursor));
        assert!(update.append);
        assert_eq!(update.data, tail);
        assert_eq!(update.cursor.file_bytes, 4 + tail.len());

        history.append("\nnext");
        assert_eq!(history.value(), "한\nnext");
        let update = history.persistence_update(Some(update.cursor));
        assert!(update.append);
        assert_eq!(update.data, "\nnext");
    }

    #[test]
    fn resumes_after_a_trimmed_escape_sequence_spanning_appends() {
        let mut history = History::new(2, 4);
        history.append("\x1b]0;hidden");
        assert_eq!(history.value(), "");
        history.append("");
        history.append("more\x1b");
        assert_eq!(history.value(), "");
        history.append("\\한");
        assert_eq!(history.value(), "한");
        history.append("🙂");
        assert_eq!(history.value(), "🙂");
    }

    #[test]
    fn incomplete_or_oversized_tails_replace_the_log_in_full() {
        let mut history = History::new(2, 5);
        let cursor = history.persistence_update(None).cursor;
        history.append("old🙂x");
        for (offset, file_bytes) in [
            (0, 0), // The requested suffix was trimmed.
            (4, 3), // Inside the emoji.
            (7, 5), // Ahead of the stream.
            (3, 6), // Appending would exceed the file limit.
            (3, usize::MAX),
        ] {
            let update = history.persistence_update(Some(PersistenceCursor {
                offset,
                file_bytes,
                ..cursor
            }));
            assert!(!update.append);
            assert_eq!(update.data, "🙂x");
            assert_eq!(update.cursor.file_bytes, 5);
        }
        let update = history.persistence_update(Some(PersistenceCursor {
            offset: 3,
            file_bytes: 5,
            ..cursor
        }));
        assert!(update.append);
        assert_eq!(update.data, "🙂x");
        assert_eq!(update.cursor.file_bytes, 10);
        let unchanged = history.persistence_update(Some(update.cursor));
        assert!(unchanged.append);
        assert_eq!(unchanged.data, "");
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
