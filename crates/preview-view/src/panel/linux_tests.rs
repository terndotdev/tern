//! Opt-in native smoke test. Run with a scratch HOME and XDG directories in
//! a Wayland or X11 session. Optional `TERN_PREVIEW_SMOKE_WEB` points to
//! a loopback fixture titled "Local HTTP fixture". With
//! `TERN_PREVIEW_SMOKE_MINIMIZE`, use the window manager to minimize and
//! restore the window at the messages printed by the test.

use std::time::{Duration, Instant};

use super::*;

#[::core::prelude::v1::test]
#[ignore = "requires a running Linux desktop and scratch HOME/XDG directories"]
fn webkit_page_keeps_its_state_across_resize_hide_and_restore() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("index.html");
    std::fs::write(
        &path,
        r#"<!doctype html><title>Preview fixture</title><link rel="stylesheet" href="site.css">
        <p>tern fixture</p><p>tern fixture</p>
        <input style="position:absolute;left:16px;top:0;width:240px;height:80px"
          oninput="document.title = 'Typed: ' + this.value">"#,
    )
    .unwrap();
    std::fs::write(scratch.path().join("site.css"), "body {background:#d10000}").unwrap();

    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(600.), px(400.)),
                    cx,
                ))),
                ..WindowOptions::default()
            };
            let (handle, panel) = gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                window.set_window_title("tern WebKitGTK smoke");
                cx.new(|cx| {
                    let mut panel = PreviewPanel::new(window, cx);
                    panel.set_surroundings(
                        Surroundings {
                            this_mac: true,
                            folder: Some(scratch.path().to_owned()),
                            ..Surroundings::default()
                        },
                        None,
                        cx,
                    );
                    panel.set_shown(true, cx);
                    panel.open_address(path.to_str().unwrap(), window, cx);
                    panel
                })
            })
            .unwrap();
            let window = PreviewWindow {
                handle,
                panel: panel.downgrade(),
            };
            cx.activate(true);
            cx.spawn(async move |cx| {
                let _scratch = scratch;
                let first = wait_for(&window, cx, "load file and stylesheet", |panel| {
                    if panel.title_for_test().as_deref() != Some("Preview fixture") {
                        return None;
                    }
                    let image = panel.raster.as_ref()?.0.test_image()?;
                    image
                        .as_bytes(0)?
                        .as_chunks::<4>()
                        .0
                        .contains(&[0, 0, 209, 255])
                        .then(|| image.size(0))
                })
                .await;
                window
                    .handle
                    .update(cx, |_, window, cx| {
                        let position = point(px(40.), px(70.));
                        window.dispatch_event(
                            PlatformInput::MouseDown(MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                click_count: 1,
                                ..MouseDownEvent::default()
                            }),
                            cx,
                        );
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position,
                                click_count: 1,
                                ..MouseUpEvent::default()
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                window
                    .handle
                    .update(cx, |_, window, cx| {
                        let mut key = Keystroke::parse("a").unwrap();
                        key.key_char = Some("a".into());
                        window.dispatch_keystroke(key, cx);
                    })
                    .unwrap();
                wait_for(&window, cx, "type in the web page", |panel| {
                    (panel.title_for_test().as_deref() == Some("Typed: a")).then_some(())
                })
                .await;
                window.update(cx, |panel, _, cx| panel.reload(cx)).unwrap();
                wait_for(&window, cx, "reload the artifact", |panel| {
                    (panel.title_for_test().as_deref() == Some("Preview fixture")).then_some(())
                })
                .await;
                window
                    .update(cx, |panel, window, cx| {
                        panel.focus_page(window, cx);
                    })
                    .unwrap();
                window
                    .handle
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("ctrl-f").unwrap(), cx);
                    })
                    .unwrap();
                wait_for(&window, cx, "open find from the focused page", |panel| {
                    panel.session.borrow().find().open.then_some(())
                })
                .await;
                window
                    .update(cx, |panel, window, cx| {
                        panel.find_input.update(cx, |input, cx| {
                            input.replace_text_in_range(None, "tern fixture", window, cx);
                        });
                    })
                    .unwrap();
                wait_for(&window, cx, "find first of two matches", |panel| {
                    let session = panel.session.borrow();
                    (session.find().label().as_deref() == Some("1/2")).then_some(())
                })
                .await;

                window
                    .update(cx, |panel, window, cx| {
                        panel.close_find(window, cx);
                        window.resize(size(px(740.), px(470.)));
                    })
                    .unwrap();
                let resized = wait_for(&window, cx, "grow the page", |panel| {
                    let next = panel.raster.as_ref()?.0.test_image()?.size(0);
                    (next.width > first.width && next.height > first.height).then_some(next)
                })
                .await;

                window
                    .update(cx, |panel, _, cx| panel.set_shown(false, cx))
                    .unwrap();
                wait_for(&window, cx, "hide the page", |panel| {
                    panel
                        .raster
                        .as_ref()?
                        .0
                        .test_image()
                        .is_none()
                        .then_some(())
                })
                .await;
                window
                    .update(cx, |panel, _, cx| panel.set_shown(true, cx))
                    .unwrap();
                wait_for(&window, cx, "restore the page", |panel| {
                    let image = panel.raster.as_ref()?.0.test_image()?;
                    (image.size(0) == resized
                        && panel.title_for_test().as_deref() == Some("Preview fixture"))
                    .then_some(())
                })
                .await;
                if let Ok(url) = std::env::var("TERN_PREVIEW_SMOKE_WEB") {
                    window
                        .update(cx, |panel, window, cx| panel.open_address(&url, window, cx))
                        .unwrap();
                    wait_for(&window, cx, "load the local HTTP page", |panel| {
                        (panel.title_for_test().as_deref() == Some("Local HTTP fixture")
                            && panel.session.borrow().navigation().can_go_back)
                            .then_some(())
                    })
                    .await;
                    window
                        .update(cx, |panel, _, _| panel.session.borrow_mut().go_back())
                        .unwrap();
                    wait_for(&window, cx, "return to the local artifact", |panel| {
                        (panel.title_for_test().as_deref() == Some("Preview fixture")
                            && panel.session.borrow().navigation().can_go_forward)
                            .then_some(())
                    })
                    .await;
                    window
                        .update(cx, |panel, _, _| panel.session.borrow_mut().go_forward())
                        .unwrap();
                    wait_for(&window, cx, "go forward to the local server", |panel| {
                        (panel.title_for_test().as_deref() == Some("Local HTTP fixture"))
                            .then_some(())
                    })
                    .await;
                    window.update(cx, |panel, _, cx| panel.reload(cx)).unwrap();
                    wait_for(&window, cx, "reload the local server", |panel| {
                        let session = panel.session.borrow();
                        (session.title().as_deref() == Some("Local HTTP fixture")
                            && !session.navigation().loading)
                            .then_some(())
                    })
                    .await;
                }
                if std::env::var_os("TERN_PREVIEW_SMOKE_MINIMIZE").is_some() {
                    eprintln!("Preview smoke ready to minimize");
                    wait_for(&window, cx, "minimize the window", |panel| {
                        panel
                            .raster
                            .as_ref()?
                            .0
                            .test_image()
                            .is_none()
                            .then_some(())
                    })
                    .await;
                    eprintln!("Preview smoke window minimized");
                    wait_for(&window, cx, "restore the window", |panel| {
                        panel.raster.as_ref()?.0.test_image().map(|_| ())
                    })
                    .await;
                }
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

struct PreviewWindow {
    handle: AnyWindowHandle,
    panel: WeakEntity<PreviewPanel>,
}

impl PreviewWindow {
    fn update<T>(
        &self,
        cx: &mut AsyncApp,
        update: impl FnOnce(&mut PreviewPanel, &mut Window, &mut Context<PreviewPanel>) -> T,
    ) -> Option<T> {
        self.handle
            .update(cx, |_, window, cx| {
                self.panel
                    .update(cx, |panel, cx| update(panel, window, cx))
                    .ok()
            })
            .ok()
            .flatten()
    }
}

async fn wait_for<T>(
    window: &PreviewWindow,
    cx: &mut AsyncApp,
    expected: &str,
    read: impl Fn(&PreviewPanel) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(observed) = window.update(cx, |panel, _, _| read(panel)).unwrap() {
            return observed;
        }
        if Instant::now() >= deadline {
            window.update(cx, |panel, window, _| {
                let session = panel.session.borrow();
                panic!(
                    "{expected}: address {}, title {:?}, find {:?}, failure {:?}, shown {}, window visible {}, image size {:?}",
                    session.address(), session.title(), session.find(), session.failure(), panel.shown,
                    window.is_visible(), panel.raster.as_ref().and_then(|(page, _, _)| page.test_image().map(|i| i.size(0)))
                );
            });
            unreachable!("the preview window closed before {expected}");
        }
        cx.background_executor()
            .timer(Duration::from_millis(20))
            .await;
    }
}

impl PreviewPanel {
    fn title_for_test(&self) -> Option<String> {
        self.session.borrow().title()
    }
}
