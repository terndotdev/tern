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
        <form id="other"></form>
        <form style="margin:0" onreset="event.preventDefault()">
        <input style="position:absolute;left:16px;top:0;width:240px;height:80px"
          onfocus="document.title = 'Form focused'"
          oninput="this.defaultValue = this.value; this.form.reset(); document.getElementById('other').reset();
            document.title = (event.isTrusted ? 'Typed: ' : 'Untrusted: ') + this.value">
        </form>
        <button style="position:absolute;left:287px;top:121px;width:10px;height:10px;padding:0;appearance:none;border:0;background:#02f1aa"
          onclick="if (event.isTrusted) document.title = 'Aligned click'"></button>
        <select style="position:absolute;left:113px;top:178px;width:160px;height:30px;appearance:none;border:0;background:#f6bb0a"
          onchange="document.title = 'Selected: ' + this.value">
          <option value="first">First option</option><option value="second">Second option</option>
        </select>
        <a style="position:absolute;left:16px;top:115px;width:180px;height:36px" href="index.html#docs"
          oncontextmenu="document.title = 'Link menu'">Read the guide</a>
        <div style="position:absolute;left:16px;top:222px;width:180px;height:36px"
          oncontextmenu="event.preventDefault(); document.title = 'Custom menu'">Custom</div>
        <div style="position:absolute;left:16px;top:270px;font:16px/30px monospace"
          onmouseup="if (event.button === 0) document.title = 'Drag ended'"
          oncontextmenu="document.title = getSelection().toString().startsWith('Plain') ? 'Selection menu' : 'Lost selection'">Plain text to select</div>
        <div style="height:1600px"></div>
        <script>addEventListener('keydown', event => {
          if (event.key === 'Escape' && document.title === 'Custom menu')
            document.title = 'Custom dismissed';
        });
        addEventListener('scroll', () => {
          document.title = scrollY > 0 ? 'Scrolled' : 'Scroll reset';
        });</script>"#,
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
            eprintln!("Preview smoke backend: {}", guess_compositor());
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
                .await
                .unwrap();
                window
                    .handle
                    .update(cx, |_, window, _| {
                        eprintln!("Preview smoke scale factor: {}", window.scale_factor());
                    })
                    .unwrap();
                window.click_painted(cx, [170, 241, 2, 255]).await.unwrap();
                wait_for(
                    &window,
                    cx,
                    "click the small control at its logical position",
                    |panel| {
                        (panel.title_for_test().as_deref() == Some("Aligned click")).then_some(())
                    },
                )
                .await
                .unwrap();
                let header = tern_ui::look::PANEL_HEADER_HEIGHT;
                window.click(cx, point(px(40.), px(header + 30.))).unwrap();
                wait_for(&window, cx, "focus the form control", |panel| {
                    (panel.title_for_test().as_deref() == Some("Form focused")).then_some(())
                })
                .await
                .unwrap();
                assert!(!window.keeps_edits(cx).await.unwrap());
                window.key(cx, "a", Some("a")).unwrap();
                window.key(cx, "shift-b", Some("B")).unwrap();
                wait_for(
                    &window,
                    cx,
                    "type lowercase and uppercase letters in the page",
                    |panel| (panel.title_for_test().as_deref() == Some("Typed: aB")).then_some(()),
                )
                .await
                .unwrap();
                window.key(cx, "backspace", None).unwrap();
                wait_for(&window, cx, "edit form text using Backspace", |panel| {
                    (panel.title_for_test().as_deref() == Some("Typed: a")).then_some(())
                })
                .await
                .unwrap();
                window.key(cx, "a", Some("한")).unwrap();
                wait_for(&window, cx, "commit translated keyboard text", |panel| {
                    (panel.title_for_test().as_deref() == Some("Typed: a한")).then_some(())
                })
                .await
                .unwrap();
                // The controlled input mirrors its edits into its default.
                // Neither a cancelled reset nor resetting another form clears them.
                assert!(window.keeps_edits(cx).await.unwrap());
                window.click_painted(cx, [10, 187, 246, 255]).await.unwrap();
                wait_for(
                    &window,
                    cx,
                    "open the select menu inside the tab",
                    |panel| panel.raster.as_ref()?.0.test_options_shown().then_some(()),
                )
                .await
                .unwrap();
                window.key(cx, "down", None).unwrap();
                window.key(cx, "enter", None).unwrap();
                wait_for(
                    &window,
                    cx,
                    "choose an HTML select option using the keyboard",
                    |panel| {
                        (panel.title_for_test().as_deref() == Some("Selected: second"))
                            .then_some(())
                    },
                )
                .await
                .unwrap();
                window
                    .button(cx, MouseButton::Right, point(px(50.), px(header + 128.)))
                    .unwrap();
                wait_for(&window, cx, "right click the link", |panel| {
                    (panel.title_for_test().as_deref() == Some("Link menu")).then_some(())
                })
                .await
                .unwrap();
                wait_for(&window, cx, "show the browser menu for a link", |panel| {
                    panel.raster.as_ref()?.0.test_menu_shown().then_some(())
                })
                .await
                .unwrap();
                window.key(cx, "escape", None).unwrap();
                wait_for(&window, cx, "dismiss the browser menu", |panel| {
                    (!panel.raster.as_ref()?.0.test_menu_shown()).then_some(())
                })
                .await
                .unwrap();
                // A cancelled contextmenu can still report the previous link.
                window
                    .button(cx, MouseButton::Right, point(px(50.), px(header + 233.)))
                    .unwrap();
                wait_for(&window, cx, "let the page handle its own menu", |panel| {
                    (panel.title_for_test().as_deref() == Some("Custom menu")
                        && !panel.raster.as_ref()?.0.test_menu_shown())
                    .then_some(())
                })
                .await
                .unwrap();
                window.key(cx, "escape", None).unwrap();
                wait_for(&window, cx, "dismiss the page's own menu", |panel| {
                    (panel.title_for_test().as_deref() == Some("Custom dismissed")).then_some(())
                })
                .await
                .unwrap();
                let line = |x| point(px(x), px(header + 285.));
                window
                    .drag(cx, MouseButton::Left, line(17.), line(135.))
                    .unwrap();
                wait_for(&window, cx, "finish dragging across the text", |panel| {
                    (panel.title_for_test().as_deref() == Some("Drag ended")).then_some(())
                })
                .await
                .unwrap();
                window.button(cx, MouseButton::Right, line(45.)).unwrap();
                wait_for(&window, cx, "keep the selection under its menu", |panel| {
                    (panel.title_for_test().as_deref() == Some("Selection menu")
                        && panel.raster.as_ref()?.0.test_copy_shown())
                    .then_some(())
                })
                .await
                .unwrap();
                window.key(cx, "escape", None).unwrap();
                window.pinch(cx, point(px(320.), px(12.)), 0.5).unwrap();
                assert_eq!(window.zoom(cx).unwrap(), 1.);
                let over_page = point(px(320.), px(190.));
                window.pinch(cx, over_page, 0.5).unwrap();
                assert_eq!(window.zoom(cx).unwrap(), 1.5);
                window.pinch(cx, over_page, -0.5).unwrap();
                assert_eq!(window.zoom(cx).unwrap(), 0.75);
                window.key(cx, "ctrl-0", None).unwrap();
                assert_eq!(window.zoom(cx).unwrap(), 1.);
                window
                    .scroll(cx, ScrollDelta::Lines(point(0., -3.)))
                    .unwrap();
                wait_for(&window, cx, "scroll the page with a wheel", |panel| {
                    (panel.title_for_test().as_deref() == Some("Scrolled")).then_some(())
                })
                .await
                .unwrap();
                window
                    .scroll(cx, ScrollDelta::Pixels(point(px(0.), px(720.))))
                    .unwrap();
                wait_for(&window, cx, "scroll back with a precise delta", |panel| {
                    (panel.title_for_test().as_deref() == Some("Scroll reset")).then_some(())
                })
                .await
                .unwrap();
                window
                    .update(cx, |panel, window, cx| panel.reload(window, cx))
                    .unwrap();
                wait_for(&window, cx, "reload the artifact", |panel| {
                    let session = panel.session.borrow();
                    (!session.navigation().loading
                        && session.title().as_deref() == Some("Preview fixture"))
                    .then_some(())
                })
                .await
                .unwrap();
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
                .await
                .unwrap();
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
                .await
                .unwrap();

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
                .await
                .unwrap();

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
                .await
                .unwrap();
                window
                    .update(cx, |panel, _, cx| panel.set_shown(true, cx))
                    .unwrap();
                wait_for(&window, cx, "restore the page", |panel| {
                    let image = panel.raster.as_ref()?.0.test_image()?;
                    (image.size(0) == resized
                        && panel.session.borrow().address().starts_with("file:"))
                    .then_some(())
                })
                .await
                .unwrap();
                if let Ok(url) = std::env::var("TERN_PREVIEW_SMOKE_WEB") {
                    window
                        .update(cx, |panel, window, cx| panel.open_address(&url, window, cx))
                        .unwrap();
                    wait_for(&window, cx, "load the local HTTP page", |panel| {
                        (panel.title_for_test().as_deref() == Some("Local HTTP fixture")
                            && panel.session.borrow().navigation().can_go_back)
                            .then_some(())
                    })
                    .await
                    .unwrap();
                    window
                        .update(cx, |panel, _, _| panel.session.borrow_mut().go_back())
                        .unwrap();
                    wait_for(&window, cx, "return to the local artifact", |panel| {
                        let session = panel.session.borrow();
                        (session.address().starts_with("file:")
                            && session.navigation().can_go_forward
                            && !session.navigation().loading)
                            .then_some(())
                    })
                    .await
                    .unwrap();
                    window
                        .update(cx, |panel, _, _| panel.session.borrow_mut().go_forward())
                        .unwrap();
                    wait_for(&window, cx, "go forward to the local server", |panel| {
                        (panel.title_for_test().as_deref() == Some("Local HTTP fixture"))
                            .then_some(())
                    })
                    .await
                    .unwrap();
                    window
                        .update(cx, |panel, window, cx| panel.reload(window, cx))
                        .unwrap();
                    wait_for(&window, cx, "reload the local server", |panel| {
                        let session = panel.session.borrow();
                        (session.title().as_deref() == Some("Local HTTP fixture")
                            && !session.navigation().loading)
                            .then_some(())
                    })
                    .await
                    .unwrap();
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
                    .await
                    .unwrap();
                    eprintln!("Preview smoke window minimized");
                    wait_for(&window, cx, "restore the window", |panel| {
                        panel.raster.as_ref()?.0.test_image().map(|_| ())
                    })
                    .await
                    .unwrap();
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
    async fn keeps_edits(&self, cx: &mut AsyncApp) -> Result<bool, String> {
        let answer = self
            .update(cx, |panel, _, _| {
                panel.session.borrow_mut().evaluate(
                    include_str!("idle.js"),
                    tern_preview::automation::World::Tern,
                )
            })
            .ok_or("preview closed before idle check")?;
        tokio::select! {
            result = answer => Ok(result.map_err(|error| error.to_string())?? == "null"),
            () = cx.background_executor().timer(Duration::from_secs(8)) => Err("idle check timed out".into()),
        }
    }

    async fn click_painted(&self, cx: &mut AsyncApp, color: [u8; 4]) -> Result<(), String> {
        // CSS pixels can differ from GPUI's logical pixels on X11 with
        // desktop text scaling. Click the center of the painted control.
        let marker = wait_for(self, cx, "paint the control", |panel| {
            let image = panel.raster.as_ref()?.0.test_image()?;
            let width = i32::from(image.size(0).width) as usize;
            let pixels = image.as_bytes(0)?.as_chunks::<4>().0;
            let matches = |pixel: &[u8; 4]| *pixel == color;
            let first = pixels.iter().position(matches)?;
            let last = pixels.iter().rposition(matches)?;
            let center = |a, b| (a + b) as f32 / 2.;
            Some(point(
                center(first % width, last % width),
                center(first / width, last / width),
            ))
        })
        .await?;
        let scale = self
            .handle
            .update(cx, |_, window, _| window.scale_factor())
            .map_err(|error| error.to_string())?;
        let header = tern_ui::look::PANEL_HEADER_HEIGHT;
        self.click(
            cx,
            point(px(marker.x / scale), px(header + marker.y / scale)),
        )
    }

    fn scroll(&self, cx: &mut AsyncApp, delta: ScrollDelta) -> Result<(), String> {
        self.handle
            .update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: point(px(320.), px(190.)),
                        delta,
                        ..ScrollEvent::default()
                    }),
                    cx,
                );
            })
            .map_err(|error| error.to_string())
    }

    fn pinch(&self, cx: &mut AsyncApp, position: Point<Pixels>, delta: f32) -> Result<(), String> {
        self.handle
            .update(cx, |_, window, cx| {
                for (phase, delta) in [
                    (TouchPhase::Started, 0.),
                    (TouchPhase::Moved, delta),
                    (TouchPhase::Ended, 0.),
                ] {
                    window.dispatch_event(
                        PlatformInput::Pinch(PinchEvent {
                            position,
                            phase,
                            delta,
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                }
            })
            .map_err(|error| error.to_string())
    }

    fn zoom(&self, cx: &mut AsyncApp) -> Option<f64> {
        self.update(cx, |panel, _, _| panel.raster.as_ref()?.0.test_zoom())?
    }

    fn click(&self, cx: &mut AsyncApp, position: Point<Pixels>) -> Result<(), String> {
        self.button(cx, MouseButton::Left, position)
    }

    fn button(
        &self,
        cx: &mut AsyncApp,
        button: MouseButton,
        position: Point<Pixels>,
    ) -> Result<(), String> {
        self.drag(cx, button, position, position)
    }

    fn drag(
        &self,
        cx: &mut AsyncApp,
        button: MouseButton,
        from: Point<Pixels>,
        position: Point<Pixels>,
    ) -> Result<(), String> {
        self.handle
            .update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position: from,
                        click_count: 1,
                        ..MouseDownEvent::default()
                    }),
                    cx,
                );
                if from != position {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: Some(button),
                            ..MouseMoveEvent::default()
                        }),
                        cx,
                    );
                }
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position,
                        click_count: 1,
                        ..MouseUpEvent::default()
                    }),
                    cx,
                );
            })
            .map_err(|error| error.to_string())
    }

    fn key(&self, cx: &mut AsyncApp, name: &'static str, text: Option<&str>) -> Result<(), String> {
        let mut keystroke = Keystroke::parse(name).map_err(|error| error.to_string())?;
        keystroke.key_char = text.map(str::to_owned);
        self.handle
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(keystroke.clone(), cx);
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            })
            .map_err(|error| error.to_string())
    }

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
) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(observed) = window
            .update(cx, |panel, _, _| read(panel))
            .ok_or_else(|| format!("preview closed before {expected}"))?
        {
            return Ok(observed);
        }
        if Instant::now() >= deadline {
            return Err(window.update(cx, |panel, window, _| {
                let session = panel.session.borrow();
                format!(
                    "{expected}: address {}, title {:?}, find {:?}, failure {:?}, shown {}, window visible {}, image size {:?}",
                    session.address(), session.title(), session.find(), session.failure(), panel.shown,
                    window.is_visible(), panel.raster.as_ref().and_then(|(page, _, _)| page.test_image().map(|i| i.size(0)))
                )
            }).unwrap_or_else(|| format!("the preview window closed before {expected}")));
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
