//! Office document, RTF, EPUB, and Jupyter notebook text extraction, ported from
//! `upstream/apps/server/src/provider/DocumentText.ts` and `documentTextWorker.ts`.

mod notebook;
mod office;
mod rtf;
mod xml;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex::Regex;
use tokio::sync::{Semaphore, watch};

pub use xml::ExtractError;

pub const DOCUMENT_EXTENSIONS: &[&str] = &[
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "epub", "ipynb",
];

pub const MAX_INPUT: u64 = 16 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 1_000_000;
const EXTRACTION_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONCURRENT: usize = 2;
const MAX_FAILED_ENTRIES: usize = 1024;
const TRANSIENT_BACKOFF: Duration = Duration::from_secs(1);

const NOTEBOOK_OUTPUT_HEADING: &str = "\nOutput:\n";
const TRUNCATED: &str = "\n\n[Extracted text truncated at document extraction limits.]";

// The patterns are fixed literals. Extracted text is only a haystack.
#[expect(
    clippy::expect_used,
    reason = "the fixed blank-line pattern uses a newline, a space and tab class, and a group with a valid repetition bound"
)]
static MULTI_BLANK_LINES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n(?:[ \t]*\n){2,}").expect("valid blank-line regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed whitespace pattern applies + to the supported Unicode whitespace class"
)]
static WS_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid whitespace regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed EPUB pattern uses supported Unicode categories and a literal underscore before an end anchor"
)]
static DESC_BOUNDARY_EPUB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{L}\p{M}\p{N}_]$").expect("valid EPUB description boundary regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed non-EPUB pattern uses supported Unicode properties and literal punctuation, with an optional quote before the end anchor"
)]
static DESC_BOUNDARY_OTHER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"[\p{L}\p{M}\p{N}_\p{Sentence_Terminal}\p{Pe}\p{Pf},;:…]['"]?$"#)
        .expect("valid non-EPUB description boundary regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed description start pattern uses a start anchor, a valid soft-hyphen escape, and supported Unicode categories"
)]
static DESC_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\u{00ad}*[\p{L}\p{M}\p{N}_]").expect("valid description start regex")
});

pub enum TextPart<'a> {
    Str(&'a str),
    CellStart,
    CellEnd,
    LineStart,
    ThematicBreak,
    RtfNoteStart,
    RtfNoteEnd,
    ColumnGap(usize),
    ImageDescription(&'a str),
    Fallback(&'a str),
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

fn js_trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_whitespace)
}

fn ends_mid_line(text: &str) -> Option<bool> {
    let trimmed = text.trim_end_matches([' ', '\t']);
    trimmed.chars().next_back().map(|ch| ch != '\n')
}

fn has_notebook_output_text(s: &str) -> bool {
    s.chars().any(|c| !is_js_whitespace(c) && c != '\0')
}

/// Takes up to `limit` UTF-16 code units from `s`, returning the prefix slice (stopping before any
/// supplementary char that would split a surrogate pair) and how many UTF-16 code units were
/// charged (capped at `limit`).
fn slice_utf16_budget(s: &str, limit: usize) -> (&str, usize) {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > limit {
            return (&s[..idx], limit);
        }
        units += ch_units;
    }
    (s, units)
}

pub struct Sink {
    extension: String,
    result: String,
    remaining: usize,
    cell_depth: usize,
    started: bool,
    space: bool,
    mid_line: bool,
    pending_thematic_break: Option<String>,
    rtf_note: Option<String>,
    ends_at_description_boundary: bool,
    after_image_description: bool,
    notebook_pending: Option<String>,
}

impl Sink {
    fn new(extension: &str) -> Self {
        Self {
            extension: extension.to_owned(),
            result: String::new(),
            remaining: MAX_OUTPUT,
            cell_depth: 0,
            started: false,
            space: false,
            mid_line: false,
            pending_thematic_break: None,
            rtf_note: None,
            ends_at_description_boundary: false,
            after_image_description: false,
            notebook_pending: None,
        }
    }

    fn take_raw(&mut self, raw: &str) -> String {
        let (prefix, charged) = slice_utf16_budget(raw, self.remaining);
        self.remaining -= charged;
        if prefix.contains('\0') {
            prefix.replace('\0', "")
        } else {
            prefix.to_owned()
        }
    }

    pub fn begin_notebook_output(&mut self) {
        self.notebook_pending = Some(String::new());
    }

    pub fn push_notebook_output(&mut self, output: &str) -> Result<(), ExtractError> {
        if let Some(pending) = self.notebook_pending.take() {
            let (prefix, _) = slice_utf16_budget(output, self.remaining);
            if has_notebook_output_text(prefix) {
                let heading_units = NOTEBOOK_OUTPUT_HEADING.encode_utf16().count();
                let room_after = self.remaining.saturating_sub(heading_units);
                let (fitting, _) = slice_utf16_budget(output, room_after);
                if !has_notebook_output_text(fitting) {
                    return Err(ExtractError::Truncation("Output budget"));
                }
                let heading = self.take_raw(NOTEBOOK_OUTPUT_HEADING);
                self.result.push_str(&heading);
                self.result.push_str(&pending);
                self.mid_line = false;
            } else {
                let value = self.take_raw(output);
                let mut next = pending;
                next.push_str(&value);
                self.notebook_pending = Some(next);
                if self.remaining == 0 {
                    return Err(ExtractError::Truncation("Output budget"));
                }
                return Ok(());
            }
        }
        let value = self.take_raw(output);
        if let Some(mid) = ends_mid_line(&value) {
            self.mid_line = mid;
        }
        self.result.push_str(&value);
        if self.remaining == 0 {
            return Err(ExtractError::Truncation("Output budget"));
        }
        Ok(())
    }

    pub fn end_notebook_output(&mut self) {
        self.notebook_pending = None;
    }

    pub fn push(&mut self, part: TextPart<'_>) -> Result<(), ExtractError> {
        let mut is_image_description = false;
        let mut is_column_gap = false;

        let mut raw = match part {
            TextPart::RtfNoteStart => {
                self.rtf_note = Some(String::new());
                return Ok(());
            }
            TextPart::RtfNoteEnd => {
                let note = self.rtf_note.take().unwrap_or_default();
                let trimmed = js_trim_end(&note);
                if trimmed.is_empty() {
                    return Ok(());
                }
                self.result.push_str(trimmed);
                "]".to_owned()
            }
            TextPart::CellStart => {
                if self.cell_depth == 0 {
                    self.started = false;
                    self.space = false;
                } else if self.started {
                    self.space = true;
                }
                self.cell_depth += 1;
                return Ok(());
            }
            TextPart::CellEnd => {
                if let Some(pending) = self.pending_thematic_break.take() {
                    let units = pending.encode_utf16().count();
                    self.remaining = self.remaining.saturating_sub(units);
                }
                self.cell_depth = self.cell_depth.saturating_sub(1);
                if self.cell_depth > 0 && self.started {
                    self.space = true;
                }
                return Ok(());
            }
            TextPart::ThematicBreak => {
                if self.mid_line && self.pending_thematic_break.is_none() {
                    self.pending_thematic_break = Some(String::new());
                }
                return Ok(());
            }
            TextPart::LineStart => {
                if !self.mid_line {
                    return Ok(());
                }
                "\n".to_owned()
            }
            TextPart::Str(s) => s.to_owned(),
            TextPart::ColumnGap(gap) => {
                is_column_gap = true;
                "\t".repeat(gap)
            }
            TextPart::ImageDescription(desc) => {
                is_image_description = true;
                desc.to_owned()
            }
            TextPart::Fallback(fb) => {
                if self.started {
                    return Ok(());
                }
                fb.to_owned()
            }
        };
        if let Some(mut pending) = self.pending_thematic_break.take() {
            let has_content = raw.chars().any(|c| c != ' ' && c != '\t');
            pending.push_str(&raw);
            if !has_content && pending.encode_utf16().count() < self.remaining {
                self.pending_thematic_break = Some(pending);
                return Ok(());
            }
            let starts_with_nl = raw.trim_start_matches([' ', '\t']).starts_with('\n');
            raw = if has_content && !starts_with_nl {
                format!("\n{pending}")
            } else {
                pending
            };
        }

        if (is_image_description || self.after_image_description)
            && self.ends_at_description_boundary
            && !(self.cell_depth > 0 && self.started && self.space)
            && DESC_START.is_match(&raw)
        {
            raw.insert(0, ' ');
        }

        if self.rtf_note.as_deref() == Some("")
            && raw.chars().any(|c| c != '\0' && !is_js_whitespace(c))
        {
            let prefix = self.take_raw("[Note: ");
            self.result.push_str(&prefix);
        }

        let mut value = self.take_raw(&raw);
        if self.cell_depth > 0 {
            value = WS_RUN.replace_all(&value, " ").into_owned();
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                let separator = if self.started && (self.space || value.starts_with(' ')) {
                    " "
                } else {
                    ""
                };
                self.started = true;
                self.mid_line = true;
                self.space = value.ends_with(' ');
                value = format!("{separator}{trimmed}");
            } else {
                self.space = value.ends_with(' ') || (value.is_empty() && self.space);
                value.clear();
            }
        } else {
            if self.result.is_empty() && !is_column_gap {
                value = js_trim_start(&value).to_owned();
            }
            if let Some(mid) = ends_mid_line(&value) {
                self.mid_line = mid;
            }
        }

        if let Some(note) = self.rtf_note.as_mut() {
            if note.is_empty() {
                note.push_str(js_trim_start(&value));
            } else {
                note.push_str(&value);
            }
        } else {
            self.result.push_str(&value);
        }

        if matches!(self.extension.as_str(), ".epub" | ".odt" | ".ods" | ".odp") {
            let trimmed_shy = value.trim_end_matches('\u{00ad}');
            if !trimmed_shy.is_empty() {
                let tail: String = trimmed_shy
                    .chars()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let boundary_re = if self.extension == ".epub" {
                    &*DESC_BOUNDARY_EPUB
                } else {
                    &*DESC_BOUNDARY_OTHER
                };
                self.ends_at_description_boundary = boundary_re.is_match(&tail);
                self.after_image_description = is_image_description;
            }
        }

        if self.remaining == 0 {
            return Err(ExtractError::Truncation("Output budget"));
        }
        Ok(())
    }

    fn finish(mut self, truncated: bool) -> Result<String, ExtractError> {
        if let Some(note) = self.rtf_note.take() {
            self.result.push_str(&note);
        }
        let collapsed = MULTI_BLANK_LINES.replace_all(&self.result, "\n\n");
        let trimmed = js_trim_end(&collapsed);
        if trimmed.is_empty() && !truncated {
            return Err(ExtractError::Message("No text extracted".into()));
        }
        if truncated {
            Ok(format!("{trimmed}{TRUNCATED}"))
        } else {
            Ok(trimmed.to_owned())
        }
    }
}

/// Extracts text from `path` given its lowercase dotted extension (e.g. `".docx"`).
/// Synchronous, suitable for running on a blocking thread with `cancelled` checked periodically.
pub fn extract_document_text(
    path: &Path,
    extension: &str,
    cancelled: &AtomicBool,
) -> Result<String, ExtractError> {
    let meta = std::fs::metadata(path).map_err(|err| ExtractError::Message(err.to_string()))?;
    let mut sink = Sink::new(extension);
    let outcome = if meta.len() > MAX_INPUT {
        Err(ExtractError::Truncation("Input byte limit"))
    } else if extension == ".ipynb" {
        match std::fs::read_to_string(path) {
            Ok(source) => notebook::extract_notebook(&source, &mut sink, cancelled),
            Err(err) => Err(ExtractError::Message(err.to_string())),
        }
    } else if extension == ".rtf" {
        match std::fs::read(path) {
            Ok(bytes) => rtf::extract_rtf(&bytes, &mut sink, cancelled),
            Err(err) => Err(ExtractError::Message(err.to_string())),
        }
    } else {
        office::extract_archive_document(path, extension, &mut sink, cancelled)
    };
    match outcome {
        Ok(()) => sink.finish(false),
        Err(ExtractError::Truncation(_)) => sink.finish(true),
        Err(err) => Err(err),
    }
}

enum FailureExpiry {
    Permanent,
    Until(Instant),
}

struct FailedCache {
    order: VecDeque<String>,
    entries: HashMap<String, FailureExpiry>,
}

impl FailedCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    fn is_suppressed(&self, path: &str, now: Instant) -> bool {
        match self.entries.get(path) {
            None => false,
            Some(FailureExpiry::Permanent) => true,
            Some(FailureExpiry::Until(until)) => *until > now,
        }
    }

    fn record(&mut self, path: String, expiry: FailureExpiry) {
        if !self.entries.contains_key(&path) {
            if self.entries.len() >= MAX_FAILED_ENTRIES
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(path.clone());
        }
        self.entries.insert(path, expiry);
    }
}

/// Manages bounded, deduplicated document text extraction into `.txt` sidecar files
/// (`DocumentText` in `upstream/apps/server/src/provider/DocumentText.ts`).
pub struct DocumentText {
    semaphore: Arc<Semaphore>,
    failed: Mutex<FailedCache>,
    in_flight: Mutex<HashMap<String, watch::Receiver<Option<Option<String>>>>>,
    attempt: AtomicU64,
}

impl Default for DocumentText {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentText {
    pub fn new() -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT)),
            failed: Mutex::new(FailedCache::new()),
            in_flight: Mutex::new(HashMap::new()),
            attempt: AtomicU64::new(0),
        }
    }

    /// Ensures the `.txt` sidecar exists beside a supported office document, returning its path.
    /// Returns `None` for unsupported extensions, oversized files (> 16 MB), failed extractions, or
    /// extractions that exceed the 15 s timeout.
    pub async fn ensure(&self, path: &str) -> Option<String> {
        let extension = path.rsplit('.').next()?.to_ascii_lowercase();
        if !DOCUMENT_EXTENSIONS.contains(&extension.as_str()) {
            return None;
        }
        let sidecar = format!("{path}.txt");
        if Path::new(&sidecar).exists() {
            return Some(sidecar);
        }

        // Deduplicate concurrent extractions of the same path.
        let (tx, mut rx) = {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = map.get(path) {
                (None, existing.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(path.to_owned(), rx.clone());
                (Some(tx), rx)
            }
        };

        let Some(tx) = tx else {
            let _ = rx.wait_for(|v| v.is_some()).await;
            return rx.borrow().clone().flatten();
        };

        let result = self.extract_locked(path, &extension, &sidecar).await;
        {
            let mut map = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(path);
        }
        let _ = tx.send(Some(result.clone()));
        result
    }

    async fn extract_locked(&self, path: &str, extension: &str, sidecar: &str) -> Option<String> {
        let _permit = self.semaphore.acquire().await.ok()?;
        if Path::new(sidecar).exists() {
            return Some(sidecar.to_owned());
        }
        {
            let failed = self
                .failed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if failed.is_suppressed(path, Instant::now()) {
                return None;
            }
        }
        let meta = match tokio::fs::metadata(path).await {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(%error, extension, "document text extraction stat failed");
                return None;
            }
        };
        if meta.len() > MAX_INPUT {
            return None;
        }

        let dotted = format!(".{extension}");
        let path_buf = PathBuf::from(path);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_flag = cancelled.clone();
        let handle = tokio::task::spawn_blocking(move || {
            extract_document_text(&path_buf, &dotted, &cancel_flag)
        });

        let content = match tokio::time::timeout(EXTRACTION_TIMEOUT, handle).await {
            Ok(Ok(Ok(text))) => text,
            Ok(Ok(Err(error))) => {
                let expiry = match error {
                    ExtractError::TimedOut => {
                        FailureExpiry::Until(Instant::now() + TRANSIENT_BACKOFF)
                    }
                    ExtractError::Message(_) | ExtractError::Truncation(_) => {
                        FailureExpiry::Permanent
                    }
                };
                self.failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(path.to_owned(), expiry);
                tracing::warn!(%error, extension, "document text extraction failed");
                return None;
            }
            Ok(Err(join_error)) => {
                self.failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(
                        path.to_owned(),
                        FailureExpiry::Until(Instant::now() + TRANSIENT_BACKOFF),
                    );
                tracing::warn!(%join_error, extension, "document text extraction task failed");
                return None;
            }
            Err(_elapsed) => {
                cancelled.store(true, Ordering::Relaxed);
                self.failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record(
                        path.to_owned(),
                        FailureExpiry::Until(Instant::now() + TRANSIENT_BACKOFF),
                    );
                tracing::warn!(extension, "document text extraction timed out");
                return None;
            }
        };

        let attempt = self.attempt.fetch_add(1, Ordering::Relaxed);
        let pending = format!("{sidecar}.{attempt}.part");
        let published = match tokio::fs::write(&pending, content.as_bytes()).await {
            Ok(()) => tokio::fs::rename(&pending, sidecar).await,
            Err(err) => Err(err),
        };
        let _ = tokio::fs::remove_file(&pending).await;
        match published {
            Ok(()) => Some(sidecar.to_owned()),
            Err(error) => {
                tracing::warn!(%error, extension, "failed to publish extracted document text");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn normalizes_blank_lines_and_unicode_cell_whitespace() {
        let mut sink = Sink::new(".ods");
        sink.push(TextPart::Str("Heading\n \t\n\nNext\n\nRow: "))
            .unwrap();
        sink.push(TextPart::CellStart).unwrap();
        sink.push(TextPart::Str("한글\u{2003}\u{00a0}\t42"))
            .unwrap();
        sink.push(TextPart::CellEnd).unwrap();

        assert_eq!(
            sink.finish(false).unwrap(),
            "Heading\n\nNext\n\nRow: 한글 42"
        );
    }

    #[test]
    fn separates_image_descriptions_at_format_specific_boundaries() {
        for (extension, text, description, expected) in [
            (
                ".epub",
                "Cafe\u{0301}\u{00ad}",
                "\u{00ad}\u{00ad}図",
                "Cafe\u{0301}\u{00ad} \u{00ad}\u{00ad}図",
            ),
            (".epub", "끝！\"", "図", "끝！\"図"),
            (".odt", "끝！\"", "図", "끝！\" 図"),
            (".odt", "끝", "\u{00ad}!", "끝\u{00ad}!"),
        ] {
            let mut sink = Sink::new(extension);
            sink.push(TextPart::Str(text)).unwrap();
            sink.push(TextPart::ImageDescription(description)).unwrap();

            assert_eq!(sink.finish(false).unwrap(), expected, "{extension}");
        }
    }

    #[test]
    fn reports_empty_text_after_whitespace_normalization() {
        let mut sink = Sink::new(".odt");
        sink.push(TextPart::Str(" \n\t\n\n")).unwrap();

        assert!(matches!(
            sink.finish(false),
            Err(ExtractError::Message(message)) if message == "No text extracted"
        ));
    }

    #[test]
    fn normalizes_the_truncated_text_prefix() {
        let mut sink = Sink::new(".odt");
        sink.remaining = 6;
        assert!(matches!(
            sink.push(TextPart::Str("한글\n\n\n끝계속")),
            Err(ExtractError::Truncation("Output budget"))
        ));

        assert_eq!(sink.finish(true).unwrap(), format!("한글\n\n끝{TRUNCATED}"));
    }

    #[tokio::test]
    async fn extracts_ipynb_and_writes_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.ipynb");
        std::fs::write(
            &path,
            r#"{"cells":[{"cell_type":"code","source":["print(1)\n"],"outputs":[{"output_type":"stream","name":"stdout","text":["1\n"]}]}]}"#,
        )
        .unwrap();
        let docs = DocumentText::new();
        let sidecar = docs.ensure(path.to_str().unwrap()).await.expect("sidecar");
        assert_eq!(sidecar, format!("{}.txt", path.display()));
        let text = std::fs::read_to_string(&sidecar).unwrap();
        assert_eq!(text, "## Cell 1 (code)\nprint(1)\n\nOutput:\n1");
    }

    #[tokio::test]
    async fn ignores_oversized_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.rtf");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"{\\rtf1 hello}").unwrap();
        file.set_len(MAX_INPUT + 1).unwrap();
        let docs = DocumentText::new();
        assert!(docs.ensure(path.to_str().unwrap()).await.is_none());
        assert!(!Path::new(&format!("{}.txt", path.display())).exists());
    }

    #[tokio::test]
    async fn skips_unsupported_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.txt");
        std::fs::write(&path, "hello").unwrap();
        let docs = DocumentText::new();
        assert!(docs.ensure(path.to_str().unwrap()).await.is_none());
    }
}
