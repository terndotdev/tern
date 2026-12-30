//! Maps WebKit's UI-thread signals to the shared browser state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use tern_preview::failure::Failure;
use tern_preview::host::{FileRequest, HostEvent, HostEvents, Navigation};
use tern_preview::navigation::{Decision, decide, decide_staying};
use tern_preview::opening::{From, Presses};
use tern_protocol::preview_automation::{Dialog, DialogKind};
use webkit6::{
    FileChooserRequest, LoadEvent, NavigationPolicyDecision, NetworkError, PolicyDecision,
    PolicyDecisionType, PolicyError, ResponsePolicyDecision, ScriptDialog, ScriptDialogType,
    WebView, prelude::*,
};

use super::files::Files;
use super::opening::{self, Opening};
use super::storage::Developed;

pub(super) struct State {
    pub shows: super::Shows,
    pub events: HostEvents,
    site: Rc<super::access::Site>,
    pub files: Rc<Files>,
    pub find_ticket: Cell<u64>,
    /// The page is one an agent wrote, and stays.
    pub stays: Cell<bool>,
    /// Whether it is a tab's page or that of a window a page opened.
    pub from: From,
    /// Whether what the page asks for follows a press.
    pub presses: Rc<Presses>,
    /// The window the page opened last, until WebKit says how it should look.
    pub opening: RefCell<Option<Opening>>,
    navigation: RefCell<Navigation>,
    /// The dialog the page waits on, which WebKit holds until it closes.
    dialog: RefCell<Option<ScriptDialog>>,
    /// There while the page is one a person is developing.
    developed: RefCell<Option<Developed>>,
    /// The same for the page that is about to take its place, if it comes.
    next_developed: RefCell<Option<Developed>>,
}

impl State {
    pub(super) fn connect(
        view: &WebView,
        files: Rc<Files>,
        events: HostEvents,
        from: From,
        shows: super::Shows,
    ) -> Rc<Self> {
        let state = Rc::new(Self {
            files,
            site: Rc::new(super::access::Site::new(shows)),
            shows,
            events,
            find_ticket: Cell::default(),
            stays: Cell::default(),
            from,
            presses: Rc::default(),
            opening: RefCell::default(),
            navigation: RefCell::default(),
            dialog: RefCell::default(),
            developed: RefCell::default(),
            next_developed: RefCell::default(),
        });
        opening::connect(view, &state);
        let policy = state.clone();
        view.connect_decide_policy(move |view, decision, kind| policy.policy(view, decision, kind));

        let load = state.clone();
        view.connect_load_changed(move |view, change| {
            if change == LoadEvent::Started {
                load.site.leave();
                load.next_find();
            }
            load.report(view);
            if change == LoadEvent::Committed {
                let url = view.uri().unwrap_or_default();
                load.site.commit(&url);
                load.developed
                    .replace(Developed::page(view, &url, load.shows));
                let _ = load.events.send(HostEvent::Committed);
            }
            // The page came or did not.
            load.next_developed.take();
        });
        let observed = ["uri", "title", "is-loading", "estimated-load-progress"];
        for property in observed {
            let observed = state.clone();
            view.connect_notify_local(Some(property), move |view, _| observed.report(view));
        }
        let load_failed = state.clone();
        view.connect_load_failed(move |_, _, uri, error| {
            if error.matches(NetworkError::Cancelled)
                || error.matches(PolicyError::FrameLoadInterruptedByPolicyChange)
                || error.matches(gio::IOErrorEnum::Cancelled)
            {
                return true;
            }
            let failure = if Files::is_scheme(uri) {
                Failure::FileMissing
            } else {
                network_failure(error)
            };
            load_failed.failed(uri, failure);
            true
        });
        let tls_failed = state.clone();
        view.connect_load_failed_with_tls_errors(move |view, uri, tls, flags| {
            tls_failed
                .site
                .failed(&tls_failed.events, view, uri, tls, flags);
            true
        });
        let crashed = state.clone();
        view.connect_web_process_terminated(move |view, _| {
            crashed.failed(view.uri().as_deref().unwrap_or_default(), Failure::Crashed);
        });
        let asked = state.clone();
        view.connect_script_dialog(move |_, dialog| asked.ask(dialog));
        // WebKit's own chooser would open on the display tern draws the page
        // from, where nobody sees it.
        let chooser = state.clone();
        view.connect_run_file_chooser(move |_, request| {
            chooser.choose(request);
            true
        });
        let permissions = state.clone();
        view.connect_permission_request(move |view, request| {
            permissions
                .site
                .permission(&permissions.events, view, request);
            true
        });
        state
    }

    /// Holds a page's dialog for the tab to answer. Says whether it does;
    /// WebKit would otherwise show one in a window of its own.
    fn ask(&self, dialog: &ScriptDialog) -> bool {
        let kind = match dialog.dialog_type() {
            ScriptDialogType::Confirm => DialogKind::Confirm,
            ScriptDialogType::Prompt => DialogKind::Prompt,
            ScriptDialogType::Alert => DialogKind::Alert,
            _ => {
                // A page that asks to be stayed on is left all the same.
                dialog.confirm_set_confirmed(true);
                return true;
            }
        };
        self.answer_dialog(false, None);
        let default_value = match kind {
            DialogKind::Prompt => dialog.prompt_get_default_text(),
            _ => None,
        };
        let asked = Dialog {
            kind,
            message: dialog.message().unwrap_or_default().into(),
            default_value: default_value.unwrap_or_default().into(),
        };
        self.dialog.replace(Some(dialog.clone()));
        let _ = self.events.send(HostEvent::Dialog(asked));
        true
    }

    pub(super) fn answer_dialog(&self, accept: bool, text: Option<&str>) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        match dialog.dialog_type() {
            ScriptDialogType::Confirm => dialog.confirm_set_confirmed(accept),
            ScriptDialogType::Prompt if accept => dialog.prompt_set_text(text.unwrap_or_default()),
            _ => {}
        }
        dialog.close();
    }

    fn choose(&self, request: &FileChooserRequest) {
        let page = request.clone();
        // WebKitGTK does not say that the page wants a folder
        // (`webkitdirectory`), so files are picked there too.
        let request = FileRequest::new(request.selects_multiple(), false, move |files| {
            // WebKitGTK takes a path as text.
            let files: Vec<_> = files.iter().filter_map(|file| file.to_str()).collect();
            if files.is_empty() {
                page.cancel();
            } else {
                page.select_files(&files);
            }
        });
        let _ = self.events.send(HostEvent::Files(Rc::new(request)));
    }

    pub(super) fn next_find(&self) -> u64 {
        let ticket = self.find_ticket.get().wrapping_add(1);
        self.find_ticket.set(ticket);
        ticket
    }

    /// Only links the page may follow in this view. Never put the
    /// private file scheme on the clipboard.
    pub(super) fn menu_link(&self, uri: &str) -> Option<(String, String)> {
        (self.decision(uri, true) == Decision::Allow).then(|| (uri.to_owned(), self.address(uri)))
    }

    pub(super) fn address(&self, uri: &str) -> String {
        self.files.address(uri).unwrap_or_else(|| uri.to_owned())
    }

    fn report(&self, view: &WebView) {
        let snapshot = Navigation {
            url: view.uri().map(|uri| self.address(&uri)),
            title: view.title().map(Into::into).unwrap_or_default(),
            loading: view.is_loading(),
            progress: view.estimated_load_progress(),
            can_go_back: view.can_go_back(),
            can_go_forward: view.can_go_forward(),
        };
        let mut navigation = self.navigation.borrow_mut();
        if *navigation != snapshot {
            *navigation = snapshot.clone();
            let _ = self.events.send(HostEvent::Navigation(snapshot));
        }
    }

    fn failed(&self, uri: &str, failure: Failure) {
        self.site.leave();
        let _ = self.events.send(HostEvent::Failed {
            url: self.address(uri),
            failure,
        });
    }

    pub(super) fn decision(&self, uri: &str, main_frame: bool) -> Decision {
        if self.stays.get() {
            return decide_staying(uri, main_frame);
        }
        if Files::is_scheme(uri) {
            return if self.files.address(uri).is_some() {
                Decision::Allow
            } else {
                Decision::Block
            };
        }
        // Direct file URLs are always denied. The private scheme handles both
        // document and subresource file access under the granted directory.
        decide(uri, None, main_frame)
    }

    fn policy(&self, view: &WebView, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
        if let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() {
            let allow = response.is_mime_type_supported()
                && response
                    .request()
                    .and_then(|request| request.uri())
                    .is_some_and(|uri| {
                        self.decision(&uri, response.is_main_frame_main_resource())
                            == Decision::Allow
                    });
            if allow {
                if !response.is_main_frame_main_resource() {
                    // WebKitGTK does not name the frame asking for access.
                    // Stop using the top origin before a subframe can run.
                    self.site.leave();
                }
                if response.is_main_frame_main_resource() {
                    // Before the page is there to ask another site for anything.
                    let url = response.request().and_then(|request| request.uri());
                    let next = url.and_then(|url| Developed::page(view, &url, self.shows));
                    self.next_developed.replace(next);
                }
                if response.is_main_frame_main_resource()
                    && response
                        .request()
                        .and_then(|r| r.http_method())
                        .is_some_and(|m| m != "GET")
                {
                    let _ = self.events.send(HostEvent::NonGet);
                }
                decision.use_();
            } else {
                decision.ignore();
            }
            return true;
        }

        let Some(mut action) = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(|navigation| navigation.navigation_action())
        else {
            decision.ignore();
            return true;
        };
        let Some(uri) = action.request().and_then(|request| request.uri()) else {
            decision.ignore();
            return true;
        };
        if kind == PolicyDecisionType::NewWindowAction {
            // WebKit asks for the window next (`opening`), which decides.
            decision.use_();
            return true;
        }
        if self.opens_a_tab(&uri, &mut action) {
            decision.ignore();
            return true;
        }
        // WebKitGTK does not report the destination frame on navigation
        // actions. Gate external apps on user input and check the actual
        // main frame on the response before accepting its content.
        match self.decision(&uri, action.is_user_gesture()) {
            Decision::Allow => decision.use_(),
            Decision::OpenElsewhere => {
                let _ = self.events.send(HostEvent::OpenElsewhere(uri.into()));
                decision.ignore();
            }
            Decision::Block => decision.ignore(),
        }
        true
    }
}

fn network_failure(error: &gtk::glib::Error) -> Failure {
    use gio::IOErrorEnum as Io;
    if error.matches(Io::ConnectionRefused) {
        Failure::Refused
    } else if error.matches(Io::HostNotFound) {
        Failure::HostNotFound
    } else if error.matches(Io::TimedOut) {
        Failure::TimedOut
    } else if error.matches(Io::NetworkUnreachable) {
        Failure::Offline
    } else if error.matches(Io::BrokenPipe) {
        Failure::ConnectionLost
    } else {
        Failure::Other(error.message().to_owned())
    }
}
