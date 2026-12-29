//! Scripts and screenshots use WebView2's asynchronous DevTools calls.
//! Tern's scripts run in a separate world with no universal access grant.

#![allow(unsafe_code)] // The protocol call takes call-local UTF-16 pointers and an owned callback.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};
use tern_preview::automation::World;
use tern_preview::host::{Answer, Detail, PICTURE};
use tern_protocol::preview_automation::Screenshot;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR};

use super::super::png;

pub(super) fn call(
    page: &ICoreWebView2,
    method: &str,
    params: Value,
    finish: impl FnOnce(Result<Value, String>) + 'static,
) {
    let done = Rc::new(RefCell::new(Some(finish)));
    let pending = done.clone();
    let handler =
        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, value| {
            if let Some(done) = pending.borrow_mut().take() {
                done(result.map_err(|error| error.to_string()).and_then(|()| {
                    serde_json::from_str(&value).map_err(|error| error.to_string())
                }));
            }
            Ok(())
        }));
    let name = CoTaskMemPWSTR::from(method);
    let json = params.to_string();
    let json = CoTaskMemPWSTR::from(json.as_str());
    // SAFETY: Calls are made on the view's UI thread, the strings live until
    // the call returns and WebView2 retains the callback.
    let result = unsafe {
        page.CallDevToolsProtocolMethod(
            *name.as_ref().as_pcwstr(),
            *json.as_ref().as_pcwstr(),
            &handler,
        )
    };
    if let Err(error) = result
        && let Some(done) = done.borrow_mut().take()
    {
        done(Err(error.to_string()));
    }
}

/// Emulate the media feature on this page only. Setting PreferredColorScheme
/// on the WebView2 profile would affect other tabs and persist across runs.
pub(super) fn set_dark(page: &ICoreWebView2, dark: bool, answer: Option<Answer<()>>) {
    let scheme = if dark { "dark" } else { "light" };
    let params = json!({"features": [{"name": "prefers-color-scheme", "value": scheme}]});
    call(page, "Emulation.setEmulatedMedia", params, move |result| {
        if let Some(answer) = answer {
            let _ = answer.send(result.map(|_| ()).map_err(|_| {
                "WebView2 could not set this tab's color scheme. Check the WebView2 runtime and try again.".to_owned()
            }));
        }
    });
}

pub(super) fn evaluate(
    page: ICoreWebView2,
    body: &str,
    world: World,
    document: Rc<Cell<u64>>,
    finish: impl FnOnce(Result<String, String>) + 'static,
) {
    let params = json!({
        "expression": format!("(async function() {{\n{body}\n}})()"),
        "awaitPromise": true,
        "returnByValue": true,
        "allowUnsafeEvalBlockedByCSP": false,
        // A page opens a window only after a press, and Chromium does not take
        // a script for one unless it is told to.
        "userGesture": world == World::Press,
    });
    let generation = document.get();
    let run = move |page: &ICoreWebView2, context: Result<Option<i64>, String>| {
        if document.get() != generation {
            finish(Err(
                "The preview navigated before the script could run.".into()
            ));
            return;
        }
        let context = match context {
            Ok(context) => context,
            Err(error) => {
                finish(Err(error));
                return;
            }
        };
        let mut params = params;
        if let Some(context) = context {
            params["contextId"] = json!(context);
        }
        call(page, "Runtime.evaluate", params, move |result| {
            if document.get() != generation {
                finish(Err(
                    "The preview navigated before the script answered.".into()
                ));
                return;
            }
            finish(result.and_then(|json| {
                if let Some(exception) = json.get("exceptionDetails") {
                    return Err(exception
                        .pointer("/exception/description")
                        .or_else(|| exception.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("The page script failed.")
                        .to_owned());
                }
                json.pointer("/result/value")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| "The page answered nothing.".to_owned())
            }));
        });
    };
    if world == World::Page {
        run(&page, Ok(None));
        return;
    }
    let view = page.clone();
    call(&page, "Page.getFrameTree", json!({}), move |value| {
        let frame = value.and_then(|v| {
            v.pointer("/frameTree/frame/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| "WebView2 reported no main frame.".to_owned())
        });
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => {
                run(&view, Err(error));
                return;
            }
        };
        let page = view.clone();
        call(
            &view,
            "Page.createIsolatedWorld",
            json!({ "frameId": frame, "worldName": "tern" }),
            move |value| {
                run(
                    &page,
                    value.and_then(|value| {
                        value["executionContextId"]
                            .as_i64()
                            .map(Some)
                            .ok_or_else(|| {
                                "WebView2 could not create the isolated script world.".to_owned()
                            })
                    }),
                );
            },
        );
    });
}

pub(super) fn picture(page: ICoreWebView2, detail: Detail, zoom: f64, answer: Answer<Screenshot>) {
    call(
        &page,
        "Page.captureScreenshot",
        json!({ "format": "png", "fromSurface": true }),
        move |result| {
            let captured = result.and_then(|result| {
                let encoded = result["data"]
                    .as_str()
                    .ok_or("WebView2 returned no picture.")?;
                png::decode(encoded)
            });
            let _ = answer.send(captured.and_then(|image| {
                let (width, height) = image.dimensions();
                let long = width.max(height);
                let scale = match detail {
                    Detail::Full => 1.,
                    Detail::Capped => (f64::from(PICTURE) / f64::from(long.max(1))).min(1.),
                    Detail::Css => (1. / zoom).min(1.),
                };
                let width = (f64::from(width) * scale).round().max(1.) as u32;
                let height = (f64::from(height) * scale).round().max(1.) as u32;
                png::screenshot(image, width, height)
            }));
        },
    );
}
