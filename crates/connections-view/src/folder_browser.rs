//! The dialog that picks a folder on the server's machine, for a server the
//! system's own picker cannot see: to add it as a project, or to change a
//! project's folder to it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backend::Backend;
use tern_connections::folders;
use tern_protocol::filesystem::{BrowseInput, BrowseResult, FILESYSTEM_BROWSE};
use tern_ui::Sends;
use tern_ui::look::{self, Lucide, SkeletonShape::Line};

use crate::text::t;

/// What the dialog says beside the folders.
pub struct Words {
    pub heading: &'static str,
    /// What to pick, over the folders.
    pub help: Option<SharedString>,
    /// The button that takes the folder.
    pub choose: &'static str,
}

/// The server whose folders the dialog lists. The user can remove it while the dialog is open.
#[derive(Clone)]
pub struct Server {
    /// The browser opens while the workspace is being updated, so it cannot reach the
    /// backend through the workspace.
    pub backend: Backend,
    /// Whether the window still follows it. It is asked outside every update.
    pub is_followed: Rc<dyn Fn(&App) -> bool>,
}

struct FolderBrowser {
    server: Server,
    /// The path typed or reached by clicking, such as `~/code/te`.
    input: Entity<InputState>,
    help: Option<SharedString>,
    listing: FolderListing,
    _read: Option<Task<()>>,
    _changes: Subscription,
}

#[derive(Default)]
struct FolderListing {
    folder: Option<String>,
    answer: Option<Result<BrowseResult, String>>,
}

impl FolderListing {
    /// Typing another leaf in the same directory filters the current answer.
    /// Browsing another directory starts with a clean list.
    fn change_folder(&mut self, folder: Option<String>) -> bool {
        if self.folder == folder {
            return false;
        }
        self.folder = folder;
        self.answer = None;
        true
    }

    fn shows_skeleton(&self) -> bool {
        self.folder.is_some() && self.answer.is_none()
    }
}

impl FolderBrowser {
    fn new(
        server: Server,
        help: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(folders::START));
        let changes = cx.subscribe(&input, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.request(cx);
            }
        });
        let mut this = Self {
            server,
            input,
            help,
            listing: FolderListing::default(),
            _read: None,
            _changes: changes,
        };
        this.request(cx);
        this
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Asks the server for the folder the typed path names, unless it is the
    /// one asked for last.
    fn request(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let folder = folders::browsable(&query).then(|| folders::directory(&query));
        if self.listing.change_folder(folder.clone()) {
            // Each dialog only receives answers to its own requests. Moving
            // to another folder drops the previous request's UI task.
            self._read = folder.map(|partial_path| {
                let answer = self
                    .server
                    .backend
                    .call::<_, BrowseResult>(FILESYSTEM_BROWSE, BrowseInput { partial_path });
                cx.spawn(async move |this, cx| {
                    let answer = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        let result = match answer {
                            Ok(result) => result.map_err(|error| error.to_string()),
                            Err(_) if !(this.server.is_followed)(cx) => {
                                Err(t(cx).server_gone.into())
                            }
                            Err(error) => Err(error.to_string()),
                        };
                        this.listing.answer = Some(result);
                        cx.notify();
                    });
                })
            });
        }
        cx.notify();
    }

    fn go_to(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        // Setting the value sends no change event, so ask here.
        self.input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.request(cx);
    }

    /// The folder the button takes now, if the typed path names one.
    fn chosen(&self, cx: &App) -> Option<String> {
        let Some(Ok(listing)) = self.listing.answer.as_ref() else {
            return None;
        };
        folders::chosen(&self.query(cx), listing).map(str::to_owned)
    }

    /// The folder above the one listed, if there is one.
    fn up(&self) -> Option<String> {
        let Some(Ok(listing)) = self.listing.answer.as_ref() else {
            return None;
        };
        folders::parent(&listing.parent_path)
    }
}

impl Render for FolderBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, t) = (cx.theme(), t(cx));
        let query = self.query(cx);
        let up = self.up();
        let field = h_flex()
            .gap_2()
            .child(
                Button::new("folder-up")
                    .ghost()
                    .small()
                    .icon(Lucide::ArrowUp)
                    .tooltip(t.folder_up)
                    .disabled(up.is_none())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(up) = up.clone() {
                            this.go_to(up, window, cx);
                        }
                    })),
            )
            .child(div().flex_1().child(Input::new(&self.input)));
        let note = |text: SharedString| {
            div()
                .p_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = if self.listing.shows_skeleton() {
            folder_skeleton(t.loading_folders, cx).into_any_element()
        } else {
            match self.listing.answer.as_ref() {
                None => note(t.folder_path_hint.into()).into_any_element(),
                Some(Err(error)) => note(error.clone().into()).into_any_element(),
                Some(Ok(listing)) => {
                    let entries = folders::visible(listing, folders::leaf(&query));
                    if entries.is_empty() {
                        note(t.no_folders.into()).into_any_element()
                    } else {
                        v_flex()
                            .children(entries.into_iter().enumerate().map(|(index, entry)| {
                                let target = folders::inside(&entry.full_path);
                                h_flex()
                                    .id(("folder", index))
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_sm()
                                    .hover(|style| style.bg(theme.accent))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.muted_foreground)
                                            .child(Lucide::Folder),
                                    )
                                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.go_to(target.clone(), window, cx);
                                    }))
                            }))
                            .into_any_element()
                    }
                }
            }
        };
        let help = self.help.clone().map(|help| {
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(help)
        });
        v_flex().gap_2().children(help).child(field).child(
            div()
                .id("folders")
                .h(px(320.))
                .overflow_y_scroll()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .p_1()
                .child(body),
        )
    }
}

fn folder_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("folder-browser-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .children([0.43, 0.32, 0.52, 0.36, 0.47].map(|width| {
            h_flex()
                .h(px(28.))
                .px_2()
                .gap_2()
                .child(look::skeleton(Line, cx).size_4().flex_none())
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
        }))
}

/// To add this folder of the server as a project.
pub struct Add(pub String);

/// Opens the dialog that adds a folder of `server` as a project.
pub fn open(server: Server, add: Sends<Add>, window: &mut Window, cx: &mut App) {
    let t = t(cx);
    let words = Words {
        heading: t.add_project,
        help: None,
        choose: t.add_project_prompt,
    };
    pick(server, words, window, cx, move |folder, _, cx| {
        add.send(Add(folder), cx);
    });
}

/// Opens the dialog that lists the folders of `server`, starting at its home,
/// and passes the one the user picks to `then`.
pub fn pick(
    server: Server,
    words: Words,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let Words {
        heading,
        help,
        choose,
    } = words;
    let browser = cx.new(|cx| FolderBrowser::new(server, help, window, cx));
    let take = {
        let browser = browser.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            if let Some(folder) = browser.read(cx).chosen(cx) {
                window.close_dialog(cx);
                then(folder, window, cx);
            }
        })
    };
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            let input = browser.read(cx).input.clone();
            input.focus_handle(cx).focus(window, cx);
        }
        let has_folder = browser.read(cx).chosen(cx).is_some();
        let (on_ok, on_button) = (take.clone(), take.clone());
        tern_ui::surfaces::dialog(dialog, heading, browser.clone(), cx)
            .on_ok(move |_, window, cx| {
                on_ok(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t(cx).cancel))
                    .child(
                        Button::new("choose-folder")
                            .primary()
                            .label(choose)
                            .disabled(!has_folder)
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::TestAppContext;
    use tern_backend::{Backend, RecordedGit};
    use tern_l10n::Locale;

    use super::{BrowseResult, FolderBrowser, FolderListing, Server};

    #[gpui_kit::test]
    fn a_server_that_was_removed_as_its_folders_were_read_is_said(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (backend, mut asked) = Backend::record_git();
        let followed = Rc::new(Cell::new(true));
        let server = Server {
            backend,
            is_followed: Rc::new({
                let followed = followed.clone();
                move |_| followed.get()
            }),
        };
        let (browser, cx) =
            cx.add_window_view(|window, cx| FolderBrowser::new(server, None, window, cx));
        // The connection goes with the window's hold on the server, and the question with it.
        followed.set(false);
        let asked = asked();
        assert!(matches!(asked[..], [RecordedGit::Call(_)]));
        drop(asked);
        cx.run_until_parked();
        let gone = crate::text::text(Locale::English).server_gone;
        browser.read_with(cx, |browser, _| {
            assert_eq!(browser.listing.answer, Some(Err(gone.to_owned())));
        });
    }

    #[test]
    fn only_a_new_directory_shows_a_skeleton() {
        let mut listing = FolderListing::default();
        assert!(!listing.shows_skeleton());
        assert!(listing.change_folder(Some("/projects".into())));
        assert!(listing.shows_skeleton());
        listing.answer = Some(Ok(BrowseResult {
            parent_path: "/projects".into(),
            entries: Vec::new(),
        }));
        assert!(!listing.change_folder(Some("/projects".into())));
        assert!(!listing.shows_skeleton());
        assert!(listing.change_folder(Some("/other".into())));
        assert!(listing.shows_skeleton());
        assert!(listing.answer.is_none());
        listing.answer = Some(Err("Folder unavailable".into()));
        assert!(!listing.shows_skeleton());
        assert!(listing.change_folder(None));
        assert!(!listing.shows_skeleton());
    }
}
