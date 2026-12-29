//! The windows and tabs a page asks for. WebView2 waits while tern makes the web
//! view of a window, and takes it once it is there. It is made from the page's
//! own environment, which ties the two together: they hear each other and share
//! cookies.
//!
//! wry hears the same event and does not hand on who asked, so tern hears it
//! too. wry answers that nothing opens, and what tern answers comes after.

#![allow(unsafe_code)] // The events and web views are COM objects of this UI thread.

use std::rc::Rc;

use tern_preview::host::HostEvent;
use tern_preview::opening::{Asked, BLANK, By, From, NewWindow, Opens};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_2, ICoreWebView2Deferral, ICoreWebView2Environment,
    ICoreWebView2NewWindowRequestedEventArgs, ICoreWebView2NewWindowRequestedEventArgs2,
    ICoreWebView2WindowFeatures,
};
use webview2_com::{
    CoTaskMemPWSTR, NewWindowRequestedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_SHIFT,
};
use windows::core::Interface as _;

use super::super::{Host, Opened, Shows};
use super::{State, WindowsWebView};

/// A page that waits for the web view of its window. When this goes away
/// before it has one, the page hears that no window opened.
pub(super) struct Waiting {
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    pub(super) environment: ICoreWebView2Environment,
}

impl Waiting {
    /// Hands `page` over, which nothing has loaded in yet. It goes where the
    /// page that asked sends it.
    pub(super) fn give(self, page: &ICoreWebView2) -> windows::core::Result<()> {
        // SAFETY: the deferral, which ends with this, keeps the arguments good.
        unsafe { self.args.SetNewWindow(page) }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // SAFETY: the deferral ends once, here.
        let _ = unsafe { self.deferral.Complete() };
    }
}

pub(super) fn connect(page: &ICoreWebView2, state: &Rc<State>) -> webview2_com::Result<()> {
    let asked = state.clone();
    let closed = state.clone();
    // SAFETY: the view owns both callbacks, which run on its UI thread.
    unsafe {
        page.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |page, args| {
                if let (Some(page), Some(args)) = (page, args) {
                    open(&asked, &page, args)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                closed.send(HostEvent::Closed);
                Ok(())
            })),
            &mut 0,
        )?;
    }
    Ok(())
}

fn open(
    state: &State,
    page: &ICoreWebView2,
    args: ICoreWebView2NewWindowRequestedEventArgs,
) -> windows::core::Result<()> {
    let mut uri = Default::default();
    let mut name = Default::default();
    let mut pressed = Default::default();
    // SAFETY: outputs that live through calls on the event's own thread. The
    // guards below free the strings.
    let features = unsafe {
        // WebView2 opens none of its own, whatever comes of this.
        args.SetHandled(true)?;
        args.Uri(&mut uri)?;
        args.IsUserInitiated(&mut pressed)?;
        // WebView2 has said it since 2021. Without it the name counts for none.
        if let Ok(args) = args.cast::<ICoreWebView2NewWindowRequestedEventArgs2>() {
            args.Name(&mut name)?;
        }
        args.WindowFeatures()?
    };
    let uri = CoTaskMemPWSTR::from(uri).to_string();
    let named = !CoTaskMemPWSTR::from(name).to_string().is_empty();
    let address = state.address(&uri);
    let asked = Asked {
        url: &address,
        from: if state.inline.is_some() {
            From::AgentsPage
        } else {
            state.from
        },
        by: asked_by(&uri, named, &features),
        pressed: pressed.as_bool(),
        decision: state.decision(&uri, true),
    };
    match asked.opens() {
        Opens::Window => {
            // SAFETY: calls on the event's own thread. The deferral keeps the
            // page waiting until `Waiting` goes.
            let waiting = unsafe {
                Waiting {
                    environment: page.cast::<ICoreWebView2_2>()?.Environment()?,
                    deferral: args.GetDeferral()?,
                    args,
                }
            };
            let (events, received) = tokio::sync::mpsc::unbounded_channel();
            let opened = Opened::new(received, true, move |window, cx| {
                let view =
                    WindowsWebView::open_for(window, cx, events, Shows::Tab, Some(waiting)).ok()?;
                Some(Host::over(Box::new(view)))
            });
            let window = NewWindow::new(size(&features), opened);
            state.send(HostEvent::Opened(Rc::new(window)));
        }
        Opens::Here => {
            let uri = CoTaskMemPWSTR::from(uri.as_str());
            // SAFETY: a call on the page's own thread with a string that lives
            // through it.
            unsafe { page.Navigate(*uri.as_ref().as_pcwstr())? };
        }
        Opens::Tab { background } => state.send(HostEvent::NewTab {
            url: address,
            background,
        }),
        Opens::Elsewhere => state.send(HostEvent::OpenElsewhere(uri)),
        Opens::Nothing => {}
    }
    Ok(())
}

/// What on the page asks. WebView2 says nothing apart for a link with
/// `target="_blank"` and for `window.open` with neither a name nor features, so
/// both are taken for a link, whose tab cannot hear the page. A window that is
/// `named` or opens empty is taken for a script's. It does not say either that
/// the middle button was used, whose tab comes to the front.
fn asked_by(uri: &str, named: bool, features: &ICoreWebView2WindowFeatures) -> By {
    let mut sized = Default::default();
    let mut placed = Default::default();
    let mut toolbar = true.into();
    // SAFETY: outputs that live through calls on the event's own thread.
    unsafe {
        let _ = features.HasSize(&mut sized);
        let _ = features.HasPosition(&mut placed);
        let _ = features.ShouldDisplayToolbar(&mut toolbar);
    }
    // A `popup` has no toolbar, whether or not it says how large it is.
    let shaped = sized.as_bool() || placed.as_bool() || !toolbar.as_bool();
    if shaped || named || uri.is_empty() || uri == BLANK {
        return By::Script;
    }
    // The event is a moment behind the click, and WebView2's own process has
    // the keyboard, so this reads what is held now.
    // SAFETY: the call only reads the keyboard.
    let held = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) } < 0;
    By::link(held(VK_CONTROL), false, held(VK_SHIFT))
}

fn size(features: &ICoreWebView2WindowFeatures) -> (Option<f32>, Option<f32>) {
    let mut sized = Default::default();
    let (mut width, mut height) = (0, 0);
    // SAFETY: outputs that live through calls on the event's own thread.
    unsafe {
        let _ = features.HasSize(&mut sized);
        let _ = features.Width(&mut width);
        let _ = features.Height(&mut height);
    }
    let side = |side: u32| (sized.as_bool() && side > 0).then_some(side as f32);
    (side(width), side(height))
}
