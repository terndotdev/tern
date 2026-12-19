//! What the composer holds, with no thread behind it, for tests and the
//! examples: attachments in each of their states, attachments with their
//! chips in the text, and the rows of the `@` and `/` menu. Behind the
//! `testing` feature.

use std::io::Cursor;

use tern_composer::attachments::{self, AttachError};
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::composer_menu::{CommandAction, CommandItem, file_link};
use tern_core::file_picker::FileMatch;

use crate::intake::{self, Preview};
use crate::menu::Row;

/// A gradient `width` by `height` in the hue of `blue`, as a PNG.
fn gradient(width: u32, height: u32, blue: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([
            (x * 255 / width.max(1)) as u8,
            (y * 255 / height.max(1)) as u8,
            blue,
        ])
    });
    let mut png = Vec::new();
    // Encoding in memory does not fail; should it, the empty image is
    // turned away as empty, which the strip shows.
    if image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .is_err()
    {
        png.clear();
    }
    png
}

/// Takes `name` in with `bytes`, as reading it would.
fn take_in(staged: &mut ComposerAttachments<Preview>, name: &str, bytes: Vec<u8>) {
    let id = staged.begin(name, false).id.clone();
    let preview = intake::preview(&bytes);
    staged.finish(&id, attachments::attach(name, bytes), preview);
}

/// Two images ready, one still being read, one turned away, a file ready
/// and a file still being read.
pub fn attachments() -> ComposerAttachments<Preview> {
    let mut staged = ComposerAttachments::default();
    take_in(&mut staged, "screenshot.png", gradient(64, 48, 200));
    take_in(&mut staged, "diagram.png", gradient(48, 64, 90));
    staged.begin("photo.png", false);
    let id = staged.begin("scan.tiff", false).id.clone();
    staged.finish(
        &id,
        Err(AttachError::Unsupported("scan.tiff".to_owned())),
        None,
    );
    take_in(
        &mut staged,
        "notes.md",
        b"# Release notes\n\n- Added the totals column.\n".to_vec(),
    );
    staged.begin("report.pdf", false);
    staged
}

/// Only images, ready.
pub fn images() -> ComposerAttachments<Preview> {
    let mut staged = ComposerAttachments::default();
    take_in(&mut staged, "screenshot.png", gradient(64, 48, 200));
    take_in(&mut staged, "diagram.png", gradient(48, 64, 90));
    take_in(&mut staged, "photo.png", gradient(64, 64, 30));
    staged
}

/// An image ready, an image still being read and a file ready, each with
/// its chip, and a text that holds a file mention and their chips.
pub fn chipped() -> (ComposerAttachments<Preview>, String) {
    let mut staged = ComposerAttachments::default();
    let mut chips = Vec::new();
    let files = [
        ("shot.png", Some(gradient(32, 32, 160))),
        ("slow.png", None),
        ("notes.md", Some(b"# Notes\n".repeat(1_600))),
    ];
    for (name, bytes) in files {
        let item = staged.begin(name, true);
        let id = item.id.clone();
        chips.push(item.chip());
        if let Some(bytes) = bytes {
            let preview = intake::preview(&bytes);
            staged.finish(&id, attachments::attach(name, bytes), preview);
        }
    }
    let text = format!(
        "Look at {} and {}, then {} and {}.",
        file_link("src/main.rs"),
        chips[0],
        chips[1],
        chips[2],
    );
    (staged, text)
}

/// The files the `@` menu lists for an empty query.
pub fn file_rows() -> Vec<Row> {
    [
        "src/main.rs",
        "src/report/totals.rs",
        "src/report/mod.rs",
        "README.md",
        "docs/report.md",
    ]
    .into_iter()
    .map(|path| {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        Row::File(FileMatch {
            path: path.to_owned(),
            name: name.to_owned(),
            name_matches: Vec::new(),
            folder: folder.to_owned(),
        })
    })
    .collect()
}

/// The commands the `/` menu lists: the model, the side chat, a provider
/// command with a description and one without, and a skill.
pub fn command_rows() -> Vec<Row> {
    let row = |action, label: &str, description: Option<&str>| {
        Row::Command(CommandItem {
            action,
            label: label.to_owned(),
            description: description.map(str::to_owned),
        })
    };
    vec![
        row(
            CommandAction::Model,
            "/model",
            Some("Change the model of this thread"),
        ),
        row(
            CommandAction::SideChat("/side"),
            "/side",
            Some("Ask in a side chat"),
        ),
        row(
            CommandAction::Provider("review".to_owned()),
            "/review",
            Some("Review the changes on this branch"),
        ),
        row(CommandAction::Provider("init".to_owned()), "/init", None),
        row(
            CommandAction::Skill("release-notes".to_owned()),
            "$release-notes",
            Some("Write the release notes"),
        ),
    ]
}
