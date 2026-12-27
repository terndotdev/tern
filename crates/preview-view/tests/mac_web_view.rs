//! The web view of a page on macOS: a page scrolled up under an opaque title
//! bar, as the window has in full screen, moves with its frame (#1416), a
//! pinch leaves a page in the conversation its size (#1606), and a page gets
//! the files that were picked for it (#1621).
//!
//! AppKit's views live on the main thread, where the test harness runs no
//! test, so these have no harness and answer cargo and cargo-nextest
//! themselves. Their window is never shown.
//!
//! AppKit and WebKit are Objective-C APIs, so these need `unsafe`. Every
//! block says what it relies on.
#![cfg_attr(target_os = "macos", allow(unsafe_code))]

#[cfg(target_os = "macos")]
fn main() -> Result<(), &'static str> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let asked = |flag: &str| args.iter().any(|arg| arg == flag);
    let named: Vec<_> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    for (name, test) in mac::TESTS {
        let wanted = named.is_empty() || named.iter().any(|part| name.contains(part.as_str()));
        if !wanted || asked("--ignored") {
            continue;
        }
        if asked("--list") {
            println!("{name}: test");
        } else {
            test()?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, msg_send};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
    use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
    use tern_preview::host::{FileRequest, HostEvent};
    use tern_preview_view::host::{Shows, page_delegate, page_view};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    type Test = (&'static str, fn() -> Result<(), &'static str>);

    pub const TESTS: [Test; 3] = [
        (
            "page_under_an_opaque_title_bar_moves_with_its_frame",
            page_under_an_opaque_title_bar_moves_with_its_frame,
        ),
        (
            "a_pinch_leaves_a_page_in_the_conversation_its_size",
            a_pinch_leaves_a_page_in_the_conversation_its_size,
        ),
        (
            "a_page_gets_the_files_that_were_picked_and_can_ask_again",
            a_page_gets_the_files_that_were_picked_and_can_ask_again,
        ),
    ];

    /// Its title says what the file buttons got.
    const UPLOADS: &str = r#"<input type="file" id="one">
        <input type="file" id="several" multiple>
        <input type="file" id="folder" webkitdirectory>
        <script>
        for (const input of document.querySelectorAll("input")) {
          input.oncancel = () => { document.title = "nothing"; };
          input.onchange = async () => {
            const files = Array.from(input.files, async (file) =>
              `${file.webkitRelativePath || file.name}=${await file.text()}`);
            document.title = (await Promise.all(files)).join(" ");
          };
        }
        document.title = "ready";
        </script>"#;

    /// How far WebKit pushed the page down in its view.
    fn pushed_down(view: &WKWebView) -> f64 {
        // SAFETY: a WKWebView property that is a CGFloat, on the main thread.
        unsafe { msg_send![view, _topContentInset] }
    }

    fn full_screen_window(mtm: MainThreadMarker) -> Retained<NSWindow> {
        let room = NSRect::new(NSPoint::new(0., 0.), NSSize::new(800., 600.));
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView;
        // SAFETY: NSWindow's designated initializer, on the main thread. The
        // window must not release itself as it closes, as `Retained` does.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                room,
                style,
                NSBackingStoreType::Buffered,
                true,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitlebarAppearsTransparent(false);
        window
    }

    fn page_under_an_opaque_title_bar_moves_with_its_frame() -> Result<(), &'static str> {
        let mtm = MainThreadMarker::new().ok_or("this is not the main thread")?;
        // A window needs the application first.
        let _app = NSApplication::sharedApplication(mtm);
        let window = full_screen_window(mtm);
        let content = window
            .contentView()
            .ok_or("the window has no content view")?;
        // SAFETY: WKWebView's designated initializer with a new
        // configuration, on the main thread.
        let plain = unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                NSRect::ZERO,
                &configuration,
            )
        };
        let page = page_view(Shows::Conversation, mtm);
        // Both reach 400 points over the window's top, as a page does once
        // the conversation scrolled by as much.
        let scrolled = NSRect::new(NSPoint::new(0., 0.), NSSize::new(800., 1000.));
        for view in [&plain, &page] {
            content.addSubview(view);
            view.setFrame(scrolled);
        }

        // WebKit pushes a page down in a later turn of the run loop. The plain
        // web view says when, and shows that a page here would be.
        let waited = Instant::now();
        while pushed_down(&plain) == 0. {
            assert!(
                waited.elapsed() < Duration::from_secs(10),
                "WebKit left a plain web view alone, so this checks nothing"
            );
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.05));
        }
        assert!(pushed_down(&plain) >= 400.);
        assert_eq!(pushed_down(&page), 0.);
        Ok(())
    }

    fn a_pinch_leaves_a_page_in_the_conversation_its_size() -> Result<(), &'static str> {
        let mtm = MainThreadMarker::new().ok_or("this is not the main thread")?;
        for (shows, grows) in [
            (Shows::Conversation, false),
            (Shows::Tab, true),
            (Shows::WholeWindow, true),
        ] {
            let page = page_view(shows, mtm);
            // SAFETY: a WKWebView property, on the main thread.
            assert_eq!(unsafe { page.allowsMagnification() }, grows, "{shows:?}");
        }
        Ok(())
    }

    /// Runs the page until `done` answers.
    fn wait_for<T>(
        why: &'static str,
        mut done: impl FnMut() -> Option<T>,
    ) -> Result<T, &'static str> {
        let waited = Instant::now();
        while waited.elapsed() < Duration::from_secs(10) {
            if let Some(done) = done() {
                return Ok(done);
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
        Err(why)
    }

    fn says(page: &WKWebView, title: &str) -> Result<(), &'static str> {
        // SAFETY: a WKWebView property, on the main thread.
        let now = || unsafe { page.title() }.map(|title| title.to_string());
        wait_for("", || (now().as_deref() == Some(title)).then_some(())).map_err(|_| {
            eprintln!("the page says {:?}, not {title:?}", now());
            "the page got something else"
        })
    }

    /// Presses the file button `id`, and takes what the page asks for.
    fn press(
        page: &WKWebView,
        id: &str,
        events: &mut UnboundedReceiver<HostEvent>,
    ) -> Result<Rc<FileRequest>, &'static str> {
        let script = format!("document.title = 'asked'; document.getElementById('{id}').click()");
        // SAFETY: a WKWebView method, on the main thread, with no handler.
        // WebKit runs the script as if the user had pressed.
        unsafe { page.evaluateJavaScript_completionHandler(&NSString::from_str(&script), None) };
        wait_for("the page asked for no files", || match events.try_recv() {
            Ok(HostEvent::Files(request)) => Some(request),
            _ => None,
        })
    }

    fn a_page_gets_the_files_that_were_picked_and_can_ask_again() -> Result<(), &'static str> {
        let mtm = MainThreadMarker::new().ok_or("this is not the main thread")?;
        let (sender, mut events) = unbounded_channel();
        let delegate = page_delegate(sender, mtm);
        let page = page_view(Shows::Tab, mtm);
        let load = || {
            // SAFETY: a WKWebView method, on the main thread, with no address.
            unsafe { page.loadHTMLString_baseURL(&NSString::from_str(UPLOADS), None) };
            says(&page, "ready")
        };
        // SAFETY: a WKWebView property, on the main thread. The delegate
        // outlives the page.
        unsafe { page.setUIDelegate(Some(&delegate)) };
        load()?;

        let folder = tempfile::tempdir().map_err(|_| "no scratch folder")?;
        let file = |name: &str| -> Result<PathBuf, &'static str> {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().ok_or("no folder")?).map_err(|_| "no folder")?;
            std::fs::write(&path, name).map_err(|_| "no file")?;
            Ok(path)
        };
        let (one, two) = (file("one.txt")?, file("한글 두 번째.txt")?);
        let inside = file("folder/inside.txt")?;

        let request = press(&page, "one", &mut events)?;
        assert!(!request.multiple && !request.folders);
        request.answer(std::slice::from_ref(&one));
        says(&page, "one.txt=one.txt")?;

        let request = press(&page, "several", &mut events)?;
        assert!(request.multiple && !request.folders);
        request.answer(&[one.clone(), two]);
        says(&page, "one.txt=one.txt 한글 두 번째.txt=한글 두 번째.txt")?;

        let request = press(&page, "folder", &mut events)?;
        assert!(request.folders);
        request.answer(&[inside.parent().ok_or("no folder")?.to_owned()]);
        says(&page, "folder/inside.txt=folder/inside.txt")?;

        // Canceled, and pressed again.
        press(&page, "one", &mut events)?.answer(&[]);
        says(&page, "nothing")?;

        // The page is loaded again, crashes or goes before files are picked.
        // WebKit raises for a request it hears nothing of, or hears of twice.
        let left = press(&page, "one", &mut events)?;
        load()?;
        drop(left);
        let left = press(&page, "one", &mut events)?;
        // SAFETY: a WKWebView method that takes nothing, on the main thread.
        unsafe {
            let _: () = msg_send![&page, _killWebContentProcessAndResetState];
        }
        drop(left);
        load()?;
        let left = press(&page, "one", &mut events)?;
        left.answer(&[one]);
        left.answer(&[]);
        drop(left);
        says(&page, "one.txt=one.txt")?;
        let left = press(&page, "one", &mut events)?;
        drop(page);
        drop(left);
        Ok(())
    }
}
