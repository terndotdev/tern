//! `AntigravityAcpSupport.test.ts`'s `buildAntigravityPrompt`.

use std::path::PathBuf;

use base64::Engine;
use serde_json::{Value, json};
use tempfile::TempDir;
use tern_server_acp_core::rpc::AcpError;

use crate::antigravity::{AttachmentFiles, DiskAttachments, build_antigravity_prompt};

const MIB: u64 = 1024 * 1024;

fn image() -> Value {
    json!({ "type": "image", "id": "image-1", "name": "screen.png", "mimeType": "image/png", "sizeBytes": 1 })
}

fn text_file() -> Value {
    json!({ "type": "file", "id": "text-1", "name": "example.tsx", "mimeType": "application/octet-stream", "sizeBytes": 1 })
}

fn pdf() -> Value {
    json!({ "type": "file", "id": "pdf-1", "name": "report.pdf", "mimeType": "application/pdf", "sizeBytes": 1 })
}

fn with(base: Value, extra: Value) -> Value {
    super::with(&base, extra)
}

fn all() -> Value {
    json!({ "image": true, "audio": true, "embeddedContext": true })
}

/// An attachments folder; an attachment is saved under its id.
struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn path(&self, attachment: &Value) -> PathBuf {
        self.0.path().join(attachment["id"].as_str().unwrap())
    }

    /// Saves the attachment and answers its file URI.
    fn write(&self, attachment: &Value, bytes: &[u8]) -> String {
        std::fs::write(self.path(attachment), bytes).unwrap();
        url::Url::from_file_path(self.path(attachment))
            .unwrap()
            .to_string()
    }

    fn truncate(&self, attachment: &Value, size: u64) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(self.path(attachment))
            .unwrap();
        file.set_len(size).unwrap();
    }

    fn build_with(
        &self,
        files: &dyn AttachmentFiles,
        text: Option<&str>,
        attachments: &[Value],
        capabilities: &Value,
    ) -> Result<Vec<Value>, AcpError> {
        let resolve =
            |attachment: &Value| Some(self.path(attachment).to_string_lossy().into_owned());
        build_antigravity_prompt(files, text, attachments, &resolve, capabilities)
    }

    fn build(&self, text: Option<&str>, attachments: &[Value]) -> Result<Vec<Value>, AcpError> {
        self.build_with(&DiskAttachments, text, attachments, &all())
    }
}

/// Files whose contents must not be read into the prompt.
struct NoReads;

impl AttachmentFiles for NoReads {
    fn file_size(&self, path: &str) -> std::io::Result<Option<u64>> {
        DiskAttachments.file_size(path)
    }

    fn read(&self, _: &str, _: u64) -> std::io::Result<Vec<u8>> {
        panic!("path attachments must not be read into the prompt")
    }
}

fn message(error: AcpError) -> (i64, String) {
    match error {
        AcpError::Request { code, message, .. } => (code, message),
        other => panic!("expected a request error, got {other:?}"),
    }
}

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn sends_image_bytes_as_native_image_content_alongside_the_user_prompt() {
    let fixture = Fixture::new();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jY9kAAAAASUVORK5CYII=")
        .unwrap();
    fixture.write(&image(), &bytes);
    assert_eq!(
        fixture
            .build(Some("  Explain this image.  "), &[image()])
            .unwrap(),
        [
            json!({ "type": "text", "text": "Explain this image." }),
            json!({ "type": "image", "data": base64(&bytes), "mimeType": "image/png" }),
        ]
    );
}

#[test]
fn labels_an_image_with_the_type_its_bytes_have_not_the_declared_one() {
    let fixture = Fixture::new();
    let mislabelled = with(
        image(),
        json!({ "name": "screen.jpg", "mimeType": "image/jpeg" }),
    );
    let bytes = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    fixture.write(&mislabelled, &bytes);
    let prompt = fixture
        .build(Some("Explain this image."), &[mislabelled])
        .unwrap();
    assert!(
        prompt
            .contains(&json!({ "type": "image", "data": base64(&bytes), "mimeType": "image/png" }))
    );
}

#[test]
fn embeds_utf8_and_utf16_code_and_keeps_the_upload_in_place() {
    let source = "  const name = \"caf\u{e9} 🚀\";\r\n";
    let utf16 = |big_endian: bool| -> Vec<u8> {
        format!("\u{feff}{source}")
            .encode_utf16()
            .flat_map(|unit| {
                if big_endian {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                }
            })
            .collect()
    };
    for bytes in [source.as_bytes().to_vec(), utf16(false), utf16(true)] {
        let fixture = Fixture::new();
        let uri = fixture.write(&text_file(), &bytes);
        assert_eq!(
            fixture.build(None, &[text_file()]).unwrap(),
            [
                json!({ "type": "resource", "resource": { "uri": uri, "mimeType": "application/octet-stream", "text": source } })
            ]
        );
        assert_eq!(std::fs::read(fixture.path(&text_file())).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(fixture.0.path()).unwrap().count(), 1);
    }
}

#[test]
fn keeps_folded_clipboard_text_out_of_native_context() {
    let fixture = Fixture::new();
    let pasted = with(
        text_file(),
        json!({ "name": "pasted-text.txt", "mimeType": "text/plain", "source": { "_tag": "pasted-text" } }),
    );
    fixture.write(&pasted, b"A very large crash report");
    let text = "Inspect the pasted text only as needed.";
    assert_eq!(
        fixture.build(Some(text), &[pasted]).unwrap(),
        [json!({ "type": "text", "text": text })]
    );
}

#[test]
fn keeps_a_shift_jis_csv_as_a_file_path_instead_of_failing_the_prompt() {
    let fixture = Fixture::new();
    let csv = with(
        text_file(),
        json!({ "name": "sample.csv", "mimeType": "text/csv" }),
    );
    // "オーダー番号,ステータス\n1001,完了\n" encoded as CP932.
    let hex = "8349815b835f815b94d48d862c83588365815b835e83580a313030312c8aae97b90a";
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    fixture.write(&csv, &bytes);
    let text = "How many rows does this CSV have?";
    assert_eq!(
        fixture.build(Some(text), &[csv]).unwrap(),
        [json!({ "type": "text", "text": text })]
    );
}

#[test]
fn keeps_unsupported_or_oversized_files_as_paths_without_reading_or_spending_the_budget() {
    for (name, mime_type, size) in [
        ("archive.zip", "application/zip", 50 * MIB),
        ("clip.mp4", "video/mp4", 50 * MIB),
        ("recording.aiff", "audio/aiff", 50 * MIB),
        ("large.pdf", "application/pdf", 75_000_000),
        ("large.txt", "text/plain", MIB + 1),
        ("large.wav", "audio/wav", 20 * MIB + 1),
    ] {
        let fixture = Fixture::new();
        let attachment = with(text_file(), json!({ "name": name, "mimeType": mime_type }));
        fixture.write(&attachment, b"");
        fixture.truncate(&attachment, size);
        let uri = fixture.write(&pdf(), b"");
        fixture.truncate(&pdf(), 50 * MIB);
        let text = "Inspect the file";
        assert_eq!(
            fixture
                .build_with(&NoReads, Some(text), &[attachment, pdf()], &all())
                .unwrap(),
            [
                json!({ "type": "text", "text": text }),
                json!({ "type": "resource_link", "uri": uri, "name": "report.pdf", "mimeType": "application/pdf", "size": 50 * MIB }),
            ],
            "{name}"
        );
    }
}

#[test]
fn keeps_attachments_path_only_when_native_prompt_capabilities_are_absent() {
    for capabilities in [
        Value::Null,
        json!({}),
        json!({ "image": false, "audio": false, "embeddedContext": false }),
    ] {
        let fixture = Fixture::new();
        let audio = with(
            text_file(),
            json!({ "id": "audio-1", "name": "audio.wav", "mimeType": "audio/wav" }),
        );
        let gif = with(
            image(),
            json!({ "id": "gif-1", "name": "animation.gif", "mimeType": "image/gif" }),
        );
        for (attachment, content) in [
            (&gif, &b"GIF89a"[..]),
            (&image(), b"pixels"),
            (&pdf(), b"%PDF-1.7"),
            (&text_file(), b"hello"),
            (&audio, b"RIFF"),
        ] {
            fixture.write(attachment, content);
        }
        let attachments = [image(), gif, pdf(), text_file(), audio];
        assert_eq!(
            fixture
                .build_with(&NoReads, Some("Read them"), &attachments, &capabilities)
                .unwrap(),
            [json!({ "type": "text", "text": "Read them" })]
        );
        assert_eq!(
            fixture
                .build_with(&NoReads, Some("Continue"), &[], &capabilities)
                .unwrap(),
            [json!({ "type": "text", "text": "Continue" })]
        );
    }
    // An image format the agent does not take stays a path even when it takes images.
    let fixture = Fixture::new();
    let gif = with(
        image(),
        json!({ "name": "animation.gif", "mimeType": "image/gif" }),
    );
    fixture.write(&gif, b"GIF89a");
    assert_eq!(
        fixture
            .build_with(&NoReads, Some("Analyze"), &[gif], &json!({ "image": true }))
            .unwrap(),
        [json!({ "type": "text", "text": "Analyze" })]
    );
}

#[test]
fn sends_supported_audio_files_as_native_audio_content() {
    for mime_type in ["audio/wav", "audio/wav;codecs=1", "Audio/WAV \t; codecs=1"] {
        let fixture = Fixture::new();
        let audio = with(
            text_file(),
            json!({ "id": "recording-1", "name": "recording.wav", "mimeType": mime_type }),
        );
        let bytes = b"RIFF....WAVEfmt ";
        fixture.write(&audio, bytes);
        assert_eq!(
            fixture.build(Some("Transcribe this."), &[audio]).unwrap(),
            [
                json!({ "type": "text", "text": "Transcribe this." }),
                json!({ "type": "audio", "data": base64(bytes), "mimeType": "audio/wav" }),
            ]
        );
    }
}

#[test]
fn rejects_oversized_images_using_file_size_instead_of_upload_metadata() {
    let fixture = Fixture::new();
    fixture.write(&image(), b"");
    fixture.truncate(&image(), 10 * MIB + 1);
    let (code, message) = message(
        fixture
            .build(Some("Read this attachment."), &[image()])
            .unwrap_err(),
    );
    assert_eq!(code, -32602);
    assert!(message.contains("'screen.png' is too large"), "{message}");
}

#[test]
fn keeps_pdf_overflow_on_the_file_path_route() {
    let fixture = Fixture::new();
    let second = with(pdf(), json!({ "id": "pdf-2", "name": "second.pdf" }));
    let first_uri = fixture.write(&pdf(), b"");
    let second_uri = fixture.write(&second, b"");
    fixture.truncate(&pdf(), 25 * MIB);
    fixture.truncate(&second, 25 * MIB);
    let link = |uri: &str, name: &str| json!({ "type": "resource_link", "uri": uri, "name": name, "mimeType": "application/pdf", "size": 25 * MIB });
    let attachments = [pdf(), second.clone()];
    let text = json!({ "type": "text", "text": "Read both" });
    assert_eq!(
        fixture.build(Some("Read both"), &attachments).unwrap(),
        [
            text.clone(),
            link(&first_uri, "report.pdf"),
            link(&second_uri, "second.pdf")
        ]
    );
    fixture.truncate(&second, 25 * MIB + 1);
    assert_eq!(
        fixture.build(Some("Read both"), &attachments).unwrap(),
        [text, link(&first_uri, "report.pdf")]
    );
}

#[test]
fn still_rejects_images_when_the_native_budget_is_full() {
    let fixture = Fixture::new();
    fixture.write(&pdf(), b"");
    fixture.truncate(&pdf(), 50 * MIB);
    fixture.write(&image(), &[1]);
    let (_, message) = message(
        fixture
            .build(Some("Inspect both."), &[pdf(), image()])
            .unwrap_err(),
    );
    assert!(message.contains("'screen.png' is too large"), "{message}");
}

/// Disk files, with one growing right after its size is read.
struct GrowsAfterStat(PathBuf);

impl AttachmentFiles for GrowsAfterStat {
    fn file_size(&self, path: &str) -> std::io::Result<Option<u64>> {
        let size = DiskAttachments.file_size(path)?;
        if std::path::Path::new(path) == self.0 {
            std::fs::write(path, "ab")?;
        }
        Ok(size)
    }

    fn read(&self, path: &str, max: u64) -> std::io::Result<Vec<u8>> {
        DiskAttachments.read(path, max)
    }
}

#[test]
fn rejects_aggregate_overflow_when_a_text_upload_grows_after_its_size_check() {
    let fixture = Fixture::new();
    fixture.write(&pdf(), b"");
    fixture.write(&text_file(), b"a");
    fixture.truncate(&pdf(), 50 * MIB - 1);
    let files = GrowsAfterStat(fixture.path(&text_file()));
    let error = fixture
        .build_with(&files, None, &[pdf(), text_file()], &all())
        .unwrap_err();
    assert_eq!(
        message(error),
        (
            -32602,
            "Attachment 'example.tsx' changed while being read and is too large.".to_owned()
        )
    );
}

#[test]
fn keeps_undecodable_code_as_a_file_path() {
    for bytes in [
        &[0x80][..],
        &[0xff, 0xfe, 0x61],
        &[0xfe, 0xff, 0x00, 0x00],
        &[0x61, 0, 0x62],
    ] {
        let fixture = Fixture::new();
        fixture.write(&text_file(), bytes);
        assert_eq!(
            fixture
                .build(Some("Read this file."), &[text_file()])
                .unwrap(),
            [json!({ "type": "text", "text": "Read this file." })],
            "{bytes:?}"
        );
    }
}

#[test]
fn reports_a_missing_upload_instead_of_sending_only_the_remaining_text() {
    let fixture = Fixture::new();
    let error = fixture
        .build(Some("Read this image."), &[image()])
        .unwrap_err();
    assert_eq!(
        message(error),
        (-32602, "Could not read attachment 'screen.png'.".to_owned())
    );
}
