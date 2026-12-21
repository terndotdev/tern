use super::*;

fn asked(name: &str, input: Value) -> Result<Operation, String> {
    call(name, &input).map(|call| call.operation)
}

#[test]
fn opening_takes_the_dev_server_over_the_url_and_shows_the_tab() {
    let operation = asked(
        "preview_open",
        json!({
            "url": "http://localhost:5173",
            "target": { "kind": "environment-port", "port": 5173, "path": "/a" },
        }),
    );
    assert_eq!(
        operation,
        Ok(Operation::Open {
            address: Some(Address::EnvironmentPort {
                port: 5173,
                https: false,
                path: Some("/a".to_owned()),
            }),
            show: true,
            reuse: true,
        })
    );
    let hidden = asked("preview_open", json!({ "show": false }));
    assert_eq!(
        hidden,
        Ok(Operation::Open {
            address: None,
            show: false,
            reuse: true,
        })
    );
    assert!(
        asked(
            "preview_open",
            json!({ "tabId": "a", "reuseExistingTab": false })
        )
        .is_err()
    );
}

#[test]
fn a_file_target_is_its_file_url() {
    let base = tempfile::tempdir().unwrap();
    let page = base.path().join("my site/index.html");
    let link = url::Url::from_file_path(&page).unwrap().to_string();
    assert!(link.contains("my%20site"), "{link}");
    let file = json!({ "kind": "file", "path": page.to_string_lossy() });
    for name in ["preview_open", "preview_navigate"] {
        let address = match asked(name, json!({ "target": file })) {
            Ok(Operation::Open { address, .. }) => address,
            Ok(Operation::Navigate { address, .. }) => Some(address),
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(address, Some(Address::Url { url: link.clone() }), "{name}");
    }
    let relative = json!({ "target": { "kind": "file", "path": "dist/index.html" } });
    let why = asked("preview_navigate", relative).unwrap_err();
    assert!(why.contains("absolute path"), "{why}");
}

#[test]
fn navigating_takes_one_address() {
    let target = json!({ "kind": "environment-port", "port": 80 });
    assert!(asked("preview_navigate", json!({})).is_err());
    assert!(
        asked(
            "preview_navigate",
            json!({ "url": "a.test", "target": target })
        )
        .is_err()
    );
    assert!(asked("preview_navigate", json!({ "target": target })).is_ok());
    assert!(asked("preview_navigate", json!({ "url": " a.test" })).is_err());
    let far = json!({ "target": { "kind": "environment-port", "port": 70_000 } });
    assert!(asked("preview_navigate", far).is_err());
}

#[test]
fn waiting_needs_a_condition_and_one_way_to_name_an_element() {
    assert!(asked("preview_wait_for", json!({})).is_err());
    assert!(
        asked(
            "preview_wait_for",
            json!({ "selector": "a", "locator": "b" })
        )
        .is_err()
    );
    let selector = asked("preview_wait_for", json!({ "selector": "#app > a" }));
    assert!(matches!(
        selector,
        Ok(Operation::WaitFor { locator: Some(locator), .. }) if locator == "css=#app > a"
    ));
}

#[test]
fn each_resize_mode_takes_only_what_goes_with_it() {
    let resize = |input: Value| viewport(&input);
    assert_eq!(resize(json!({ "mode": "fill" })), Ok(Viewport::Fill));
    assert!(resize(json!({ "mode": "fill", "width": 400, "height": 400 })).is_err());
    assert!(resize(json!({ "mode": "freeform", "width": 400 })).is_err());
    assert!(
        resize(json!({ "mode": "freeform", "width": 400, "height": 400, "preset": "pixel-7" }))
            .is_err()
    );
    assert!(resize(json!({ "mode": "freeform", "width": 100, "height": 400 })).is_err());
    assert!(resize(json!({ "mode": "preset" })).is_err());
    let turned = json!({ "mode": "preset", "preset": "pixel-7", "orientation": "landscape" });
    assert_eq!(
        resize(turned).map(|viewport| viewport.size()),
        Ok(Some((915, 412)))
    );
}

#[test]
fn a_saved_picture_is_named_after_its_site_alone() {
    assert_eq!(site("http://127.0.0.1:8000/../../etc"), "127-0-0-1");
    assert_eq!(site("https://Example.com/a?token=secret"), "example-com");
    assert_eq!(site("about:blank"), "page");
}
