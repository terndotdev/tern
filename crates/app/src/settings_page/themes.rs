//! Theme library and editor. The draft owns an application-wide preview until
//! it is saved, cancelled, or the user leaves this Settings section.

mod editor;
mod text;
mod view;

use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use gpui_kit::component::ThemeMode;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::*;
use tern_ui::theme::custom::{CustomTheme, Error as PaletteError, MAX_THEME_BYTES, import_theme};

use crate::prefs::{self, Prefs, themes};

use editor::Draft;
#[cfg(test)]
pub(super) use text::every_language;
pub(super) use text::text;

#[derive(Debug)]
enum Error {
    Palette(PaletteError),
    Library(themes::Error),
    Read,
    EditingElsewhere,
}

impl From<PaletteError> for Error {
    fn from(error: PaletteError) -> Self {
        Self::Palette(error)
    }
}

impl From<themes::Error> for Error {
    fn from(error: themes::Error) -> Self {
        Self::Library(error)
    }
}

enum Panel {
    Library,
    Import(Entity<TextareaState>),
    Edit(Box<Draft>),
    Delete(CustomTheme),
}

pub(super) struct ThemesView {
    panel: Panel,
    error: Option<Error>,
    reading: Option<Task<()>>,
    import_change: Option<Subscription>,
    _subscriptions: [Subscription; 2],
}

impl ThemesView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let owner = cx.entity_id();
        Self {
            panel: Panel::Library,
            error: None,
            reading: None,
            import_change: None,
            _subscriptions: [
                cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                cx.on_release(move |_, cx| themes::clear_preview(owner, cx)),
            ],
        }
    }

    /// Returns whether Escape dismissed a local action.
    pub(super) fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        self.error = None;
        self.reading = None;
        self.import_change = None;
        if matches!(self.panel, Panel::Library) {
            cx.notify();
            return false;
        }
        self.panel = Panel::Library;
        themes::clear_preview(cx.entity_id(), cx);
        cx.notify();
        true
    }

    fn draft(&mut self) -> Option<&mut Draft> {
        match &mut self.panel {
            Panel::Edit(draft) => Some(draft),
            _ => None,
        }
    }

    fn open_editor(
        &mut self,
        theme: CustomTheme,
        original: Option<CustomTheme>,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if themes::preview_in_use(cx.entity_id(), cx) {
            self.error = Some(Error::EditingElsewhere);
        } else {
            let draft = Draft::new(theme, original, mode, window, cx);
            self.panel = Panel::Edit(Box::new(draft));
            self.import_change = None;
            self.error = None;
            self.preview(cx);
        }
        cx.notify();
    }

    fn preview(&self, cx: &mut Context<Self>) {
        if let Panel::Edit(draft) = &self.panel {
            themes::preview(cx.entity_id(), draft.mode, draft.palette().clone(), cx);
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Panel::Edit(draft) = &self.panel else {
            return;
        };
        if draft.error.is_some() {
            return;
        }
        let result = draft
            .theme
            .clone()
            .named(draft.name.read(cx).value().as_str())
            .map_err(Error::from)
            .and_then(|theme| {
                themes::save_theme(theme, draft.original.as_ref(), draft.mode, cx)
                    .map_err(Error::from)
            });
        self.finish(result, cx);
    }

    fn finish(&mut self, result: Result<(), Error>, cx: &mut Context<Self>) {
        match result {
            Ok(()) => {
                self.dismiss(cx);
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).rows(7));
        self.import_change = Some(cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.error = None;
                cx.notify();
            }
        }));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.panel = Panel::Import(input);
        self.error = None;
        cx.notify();
    }

    fn import(
        &mut self,
        result: Result<CustomTheme, Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(theme) => {
                let mode = theme.primary;
                self.open_editor(theme, None, mode, window, cx);
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    fn choose_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(text(cx).choose_file.into()),
        });
        self.error = None;
        self.reading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = match paths.await {
                Ok(Ok(Some(paths))) => match paths.into_iter().next() {
                    Some(path) => Some(cx.background_spawn(async move { read_theme(&path) }).await),
                    None => None,
                },
                Ok(Ok(None)) => None,
                _ => Some(Err(Error::Read)),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.reading = None;
                if let Some(result) = result {
                    this.import(result, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

fn read_theme(path: &Path) -> Result<CustomTheme, Error> {
    if !path.metadata().map_err(|_| Error::Read)?.is_file() {
        return Err(Error::Read);
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| Error::Read)?
        .take(MAX_THEME_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Read)?;
    if bytes.len() > MAX_THEME_BYTES {
        return Err(PaletteError::TooLarge.into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| PaletteError::Json)?;
    Ok(import_theme(text)?)
}

#[cfg(test)]
mod tests {
    use super::{Error, MAX_THEME_BYTES, PaletteError, read_theme};

    #[test]
    fn reads_only_supported_theme_files_within_the_size_limit() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("theme.json");
        std::fs::write(
            &path,
            r##"{"name":"Harbor","type":"dark","colors":{"editor.background":"#193247"}}"##,
        )
        .unwrap();
        assert_eq!(read_theme(&path).unwrap().name, "Harbor");
        assert!(matches!(read_theme(scratch.path()), Err(Error::Read)));

        std::fs::write(&path, [0xff]).unwrap();
        assert!(matches!(
            read_theme(&path),
            Err(Error::Palette(PaletteError::Json))
        ));
        std::fs::write(&path, vec![b' '; MAX_THEME_BYTES + 1]).unwrap();
        assert!(matches!(
            read_theme(&path),
            Err(Error::Palette(PaletteError::TooLarge))
        ));
    }
}
