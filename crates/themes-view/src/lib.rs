//! The color themes: the user's theme library (`library`) and the Settings
//! section that lists, imports and edits them (`ThemesView`), over a [`Host`]
//! the settings page gives it. The draft owns an application-wide preview
//! until it is saved, cancelled, or the user leaves this Settings section.

mod editor;
pub mod library;
#[cfg(feature = "testing")]
pub mod testing;
mod text;
mod view;

use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ThemeMode;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::*;
use tern_core::Unique;
use tern_ui::theme::custom::{
    CustomTheme, Error as PaletteError, MAX_THEME_BYTES, Palette, import_theme,
};

use editor::Draft;
use library::Library;
#[cfg(any(test, feature = "testing"))]
pub use text::every_language;
pub use text::{Text, text};

/// What the section reads and changes in the app: the theme library the
/// prefs keep, and the palette tern draws while a theme is edited.
pub trait Host {
    /// The user's theme library.
    fn library(&self, cx: &App) -> Arc<Library>;
    /// Changes the library, keeps it for the next launch, and draws tern in
    /// the themes it then selects. Leaves it as it was when `change` fails
    /// or the library cannot be kept.
    fn update(&self, change: library::Change<'_>, cx: &mut App) -> Result<(), library::Error>;
    /// Whether an editor other than `owner`, in another window, holds the
    /// preview.
    fn preview_in_use(&self, owner: EntityId, cx: &App) -> bool;
    /// Draws tern in `palette` for `mode` while `owner` edits a theme.
    fn preview(&self, owner: EntityId, mode: ThemeMode, palette: Palette, cx: &mut App);
    /// Draws tern in its saved themes again, if `owner` holds the preview.
    fn clear_preview(&self, owner: EntityId, cx: &mut App);
    /// Draws the section again whenever the library changes.
    fn observe(&self, cx: &mut Context<ThemesView>) -> Subscription;
}

#[derive(Debug)]
enum Error {
    Palette(PaletteError),
    Library(library::Error),
    Read,
    EditingElsewhere,
}

impl From<PaletteError> for Error {
    fn from(error: PaletteError) -> Self {
        Self::Palette(error)
    }
}

impl From<library::Error> for Error {
    fn from(error: library::Error) -> Self {
        Self::Library(error)
    }
}

enum Panel {
    /// The theme list. `deleting` is the custom theme whose row asks to
    /// confirm its deletion, as it was when the user pressed Delete.
    Library {
        deleting: Option<CustomTheme>,
    },
    Import(Entity<TextareaState>),
    Edit(Box<Draft>),
}

impl Panel {
    const LIBRARY: Self = Self::Library { deleting: None };

    /// Whether `theme`'s row asks to confirm its deletion. A theme that
    /// changed since the user pressed Delete no longer asks, so a
    /// confirmation always deletes the theme the row shows.
    fn confirms_delete(&self, theme: &CustomTheme) -> bool {
        matches!(self, Self::Library { deleting: Some(deleting) } if deleting == theme)
    }

    /// Whether the section shows something Escape closes: another panel, or
    /// a row of `library` asking to confirm a deletion.
    fn dismissable(&self, library: &Library) -> bool {
        match self {
            Self::Library { deleting: None } => false,
            Self::Library { .. } => library.themes().any(|theme| self.confirms_delete(theme)),
            Self::Import(_) | Self::Edit(_) => true,
        }
    }
}

/// What the user asks by the section. Whoever has it says what is open there from then on
/// ([`ThemesView::follow`]): a theme that is edited or taken in, or the question whether to
/// delete one.
pub enum ThemeAsk {
    Open(Unique),
    /// This is over.
    Close(Unique),
}

impl EventEmitter<ThemeAsk> for ThemesView {}

/// The Color themes section, which the settings page shows under
/// Appearance.
pub struct ThemesView {
    /// What the section reads from the app.
    app: Rc<dyn Host>,
    panel: Panel,
    /// Names what the panel shows to whoever has the section. The list alone has none.
    work: Option<Unique>,
    /// What the user asked for, until it is open.
    asked: Option<(Unique, Panel)>,
    error: Option<Error>,
    reading: Option<Task<()>>,
    import_change: Option<Subscription>,
    _subscriptions: [Subscription; 2],
}

impl ThemesView {
    pub fn new(app: Rc<dyn Host>, cx: &mut Context<Self>) -> Self {
        let owner = cx.entity_id();
        let releasing = app.clone();
        Self {
            _subscriptions: [
                app.observe(cx),
                cx.on_release(move |_, cx| releasing.clear_preview(owner, cx)),
            ],
            app,
            panel: Panel::LIBRARY,
            work: None,
            asked: None,
            error: None,
            reading: None,
            import_change: None,
        }
    }

    /// Whether the section still shows something that Escape closes.
    pub fn dismissable(&self, cx: &App) -> bool {
        self.panel.dismissable(&self.app.library(cx))
    }

    /// Goes back to the list, without what went wrong there.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if let Some(work) = self.work {
            cx.emit(ThemeAsk::Close(work));
        }
        self.show_library(cx);
    }

    /// Forgets what went wrong, as the user goes elsewhere in the settings.
    pub fn forget_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    fn show_library(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.reading = None;
        self.import_change = None;
        let editing = !matches!(self.panel, Panel::Library { .. });
        self.panel = Panel::LIBRARY;
        self.work = None;
        if editing {
            self.app.clear_preview(cx.entity_id(), cx);
        }
        cx.notify();
    }

    fn ask(&mut self, panel: Panel, cx: &mut Context<Self>) {
        let work = Unique::fresh();
        self.asked = Some((work, panel));
        cx.emit(ThemeAsk::Open(work));
    }

    /// Goes on with what is open by now, and ends anything else.
    pub fn follow(&mut self, open: Option<Unique>, cx: &mut Context<Self>) {
        let asked = self.asked.take_if(|(work, _)| Some(*work) == open);
        if let Some((work, panel)) = asked {
            self.work = Some(work);
            self.panel = panel;
            self.preview(cx);
            cx.notify();
        } else if self.work.is_some() && self.work != open {
            self.show_library(cx);
        }
    }

    /// Asks `theme`'s row to confirm its deletion, in place of any other
    /// row's.
    fn confirm_delete(&mut self, theme: CustomTheme, cx: &mut Context<Self>) {
        self.error = None;
        let deleting = Some(theme);
        self.ask(Panel::Library { deleting }, cx);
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
        if self.app.preview_in_use(cx.entity_id(), cx) {
            self.error = Some(Error::EditingElsewhere);
            // The user turned to another theme, so a row that asked to
            // confirm a deletion stops asking.
            if let Panel::Library { deleting } = &mut self.panel
                && deleting.take().is_some()
                && let Some(work) = self.work.take()
            {
                cx.emit(ThemeAsk::Close(work));
            }
        } else {
            let draft = Draft::new(theme, original, mode, window, cx);
            self.import_change = None;
            self.error = None;
            self.ask(Panel::Edit(Box::new(draft)), cx);
        }
        cx.notify();
    }

    fn preview(&self, cx: &mut Context<Self>) {
        if let Panel::Edit(draft) = &self.panel {
            self.app
                .preview(cx.entity_id(), draft.mode, draft.palette().clone(), cx);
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
                self.change(
                    |library| library.save_theme(theme, draft.original.as_ref(), draft.mode),
                    cx,
                )
            });
        self.finish(result, cx);
    }

    /// Changes the library through the app.
    fn change(
        &self,
        change: impl FnOnce(&mut Library) -> Result<(), library::Error>,
        cx: &mut App,
    ) -> Result<(), Error> {
        self.app.update(Box::new(change), cx).map_err(Error::from)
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
        self.error = None;
        self.ask(Panel::Import(input), cx);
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
    use gpui_kit::component::ThemeMode;
    use tern_ui::theme::custom::CustomTheme;

    use super::library::Library;
    use super::{Error, MAX_THEME_BYTES, PaletteError, Panel, read_theme};

    /// Three custom themes, with Cove, the second, chosen for dark.
    fn three_themes() -> (Library, [CustomTheme; 3]) {
        let mut library = Library::default();
        for name in ["Bay", "Cove", "Dune"] {
            let theme = CustomTheme::new(ThemeMode::Dark).named(name).unwrap();
            library.save_theme(theme, None, ThemeMode::Dark).unwrap();
        }
        library.select(ThemeMode::Dark, Some("Cove")).unwrap();
        let themes = library.themes().cloned().collect::<Vec<_>>();
        (library, themes.try_into().unwrap())
    }

    #[test]
    fn only_the_row_pressed_asks_to_confirm_and_escape_cancels_it() {
        let (library, [bay, cove, dune]) = three_themes();
        let asking = |panel: &Panel| [&bay, &cove, &dune].map(|theme| panel.confirms_delete(theme));

        assert_eq!(asking(&Panel::LIBRARY), [false; 3]);
        assert!(!Panel::LIBRARY.dismissable(&library));

        let confirming = Panel::Library {
            deleting: Some(cove.clone()),
        };
        assert_eq!(asking(&confirming), [false, true, false]);
        assert!(confirming.dismissable(&library));

        let confirming = Panel::Library {
            deleting: Some(dune.clone()),
        };
        assert_eq!(asking(&confirming), [false, false, true]);
    }

    #[test]
    fn a_theme_that_changed_or_went_no_longer_asks() {
        let (mut library, [_, cove, _]) = three_themes();
        let confirming = Panel::Library {
            deleting: Some(cove.clone()),
        };
        let mut edited = cove.clone();
        edited.set_palette(ThemeMode::Light, Default::default());
        library
            .save_theme(edited.clone(), Some(&cove), ThemeMode::Dark)
            .unwrap();
        assert!(!confirming.confirms_delete(&edited));
        assert!(!confirming.dismissable(&library));

        let (mut library, [_, cove, _]) = three_themes();
        library.delete(&cove).unwrap();
        assert_eq!(library.themes().count(), 2);
        assert_eq!(library.selected(ThemeMode::Dark), None);
        assert!(
            !Panel::Library {
                deleting: Some(cove)
            }
            .dismissable(&library)
        );
    }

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
