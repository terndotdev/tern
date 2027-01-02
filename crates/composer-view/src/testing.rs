//! A composer with no thread behind it ([`Alone`]), for tests and the
//! examples, and what one holds: attachments in each of their states,
//! attachments with their chips in the text, and the files, commands and
//! skills its menu lists. Behind the `testing` feature.

use std::io::Cursor;

use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};
use tern_composer::attachments::{self, AttachError};
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::composer_menu::file_link;
use tern_composer::dispatch::FollowUp;
use tern_protocol::project::{EntryKind, ProjectEntry, SearchEntriesResult};
use tern_protocol::server::{ProviderSkill, ProviderSlashCommand};
use tern_ui::Sends;

use crate::card::{Parts, QuestionWords};
use crate::catalog::CommandCatalog;
use crate::composer::{Ask, Composer, Settings, Uses};
use crate::intake::{self, Preview};

/// What a composer uses where there is no app: the settings as they come, links that the
/// system opens and no model menu.
pub const USES: Uses = Uses {
    settings: |_| Settings {
        follow_up: FollowUp::Steer,
        continues_lists: true,
        skills_in_commands: true,
        alternate_keys: None,
        alternate_is_enter: true,
    },
    open_link: |href, _, _, cx| cx.open_url(href),
    open_models: |_, _| {},
};

/// What a composer is drawn with where nothing else has a part of it.
pub fn no_parts() -> Parts {
    Parts {
        mode: None,
        model: None,
        notice: None,
        limit_banner: None,
        question_banner: None,
        question: None,
        queue_notice: None,
        failure: None,
        // No viewer opens for the thumbnails.
        gallery: Box::new(|_| Box::new(|tile, _| tile)),
        leaves_escape: false,
    }
}

/// What a composer says while one of several questions waits.
pub const QUESTION_WORDS: QuestionWords = QuestionWords {
    placeholder: "Type your own answer",
    previous: "Previous",
    next: "Submit answers",
};

/// A composer on a thread that nobody else knows of, with what it asked.
pub struct Alone {
    pub composer: Entity<Composer>,
    pub asked: Vec<Ask>,
}

impl Alone {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(USES, window, cx));
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        let to = cx.weak_entity();
        let asks = Sends::new(
            to,
            window.window_handle(),
            |ask| ask,
            |alone: &mut Self, ask, _, _| alone.asked.push(ask),
        );
        composer.update(cx, |composer, cx| composer.turn(true, asks, cx));
        let asked = Vec::new();
        Self { composer, asked }
    }
}

impl Render for Alone {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let composer = self.composer.clone();
        let composer = composer.update(cx, |composer, cx| {
            composer.render(no_parts(), |column| column, window, cx)
        });
        // Room for the menu above it.
        div().size_full().pt(px(400.)).child(composer)
    }
}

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

/// The files a project has for the `@` menu, as the server answers `query`.
pub fn files(query: &str) -> SearchEntriesResult {
    let entries = [
        "src/main.rs",
        "src/report/totals.rs",
        "src/report/mod.rs",
        "README.md",
        "docs/report.md",
    ]
    .into_iter()
    .filter(|path| path.to_lowercase().contains(&query.to_lowercase()))
    .map(|path| ProjectEntry {
        path: path.to_owned(),
        kind: EntryKind::File,
        ignored: false,
    })
    .collect();
    SearchEntriesResult {
        entries,
        truncated: false,
    }
}

/// What a provider offers in the `/` and `$` menus: a command with a
/// description and one without, and a skill.
pub fn catalog() -> CommandCatalog {
    let command = |name: &str, description: Option<&str>| ProviderSlashCommand {
        name: name.to_owned(),
        description: description.map(str::to_owned),
        input: None,
    };
    CommandCatalog {
        commands: vec![
            command("review", Some("Review the changes on this branch")),
            command("init", None),
        ],
        skills: vec![ProviderSkill {
            name: "release-notes".to_owned(),
            description: Some("Write the release notes".to_owned()),
            scope: None,
            enabled: true,
            display_name: None,
            short_description: None,
            user_invocable: None,
        }],
    }
}
