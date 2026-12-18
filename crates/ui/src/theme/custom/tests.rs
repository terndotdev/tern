use std::collections::{BTreeSet, HashSet};

use super::*;

fn hex(theme: &CustomTheme, mode: ThemeMode, token: &str) -> String {
    theme
        .palette(mode)
        .unwrap()
        .color(role(token).unwrap(), mode)
        .hex()
}

#[test]
fn native_theme_round_trips_with_both_appearances() {
    let source = r##"{
        "version":2, "name":"Harbor", "appearance":"light",
        "colors":{"ui.background":"#def","surface.message":"#aabbcc","syntax.keyword":"#b12251"},
        "variants":{"dark":{"ui.background":"#17212c","terminal.green":"#37bd81","editor.background":"#101820"}}
    }"##;
    let theme = import_theme(source).unwrap();
    assert_eq!(CustomTheme::from_json(&theme.to_json()).unwrap(), theme);
    assert_eq!(hex(&theme, ThemeMode::Light, "ui.background"), "#ddeeff");
    assert_eq!(hex(&theme, ThemeMode::Light, "syntax.keyword"), "#b12251");
    assert_eq!(hex(&theme, ThemeMode::Dark, "terminal.green"), "#37bd81");
    assert_eq!(hex(&theme, ThemeMode::Dark, "editor.background"), "#101820");
    assert_ne!(
        hex(&theme, ThemeMode::Light, "ui.foreground"),
        hex(&theme, ThemeMode::Dark, "ui.foreground")
    );
}

#[test]
fn version_one_themes_load_and_save_in_version_two_names() {
    // A theme saved before syntax colors, in tern.json's object names, with
    // a role tern.json no longer has.
    let saved = json!({
        "version": 1, "name": "Harbor", "appearance": "dark",
        "colors": {
            "background": "#17212c",
            "surfaces.message": "#27333f",
            "highlight.editor.background": "#101820",
            "highlight.created": "#37bd81",
            "highlight.conflict": "#ff0000",
            "terminal.bright_green": "#59d794",
        },
        "variants": {"light": {"sidebar.background": "#fafafa"}},
    });
    for theme in [
        CustomTheme::from_json(&saved).unwrap(),
        import_theme(&saved.to_string()).unwrap(),
    ] {
        let dark = ThemeMode::Dark;
        assert_eq!(hex(&theme, dark, "ui.background"), "#17212c");
        assert_eq!(hex(&theme, dark, "surface.message"), "#27333f");
        assert_eq!(hex(&theme, dark, "editor.background"), "#101820");
        assert_eq!(hex(&theme, dark, "editor.created"), "#37bd81");
        assert_eq!(hex(&theme, dark, "terminal.bright_green"), "#59d794");
        assert_eq!(
            hex(&theme, ThemeMode::Light, "ui.sidebar.background"),
            "#fafafa"
        );
        let file = theme.to_json();
        assert_eq!(file["version"], 2);
        assert_eq!(
            file["colors"],
            json!({
                "ui.background": "#17212c",
                "surface.message": "#27333f",
                "editor.background": "#101820",
                "editor.created": "#37bd81",
                "terminal.bright_green": "#59d794",
            })
        );
        assert_eq!(CustomTheme::from_json(&file).unwrap(), theme);
    }
    // Each version reads only its own names.
    let mixed = |version: u64, key: &str| json!({"version": version, "name": "A", "appearance": "dark", "colors": {(key): "#fff"}});
    assert_eq!(
        CustomTheme::from_json(&mixed(1, "ui.background")),
        Err(Error::Role("ui.background".into()))
    );
    assert_eq!(
        CustomTheme::from_json(&mixed(2, "background")),
        Err(Error::Role("background".into()))
    );
    assert_eq!(
        import_theme(&mixed(2, "highlight.conflict").to_string()),
        Err(Error::Role("highlight.conflict".into()))
    );
}

#[test]
fn syntax_colors_reach_the_theme_in_both_modes() {
    for mode in MODES {
        let mut palette = Palette::default();
        for (token, color) in [
            ("syntax.keyword", "#123456"),
            ("syntax.string", "#20304080"),
            ("syntax.title", "#654321"),
        ] {
            palette
                .set(role(token).unwrap(), Color::parse(color).unwrap())
                .unwrap();
        }
        let config = palette.config(mode, "Harbor");
        let syntax = &config.highlight.as_ref().unwrap().syntax;
        let color = |name| syntax.style(name).unwrap().color.map(Color::from_hsla);
        assert_eq!(color("keyword"), Color::parse("#123456"));
        assert_eq!(color("string"), Color::parse("#20304080"));
        // The style keeps its font settings.
        let title = syntax.style("title").unwrap();
        assert_eq!(title.color.map(Color::from_hsla), Color::parse("#654321"));
        assert!(title.font_weight.is_some());
        // What the palette leaves alone keeps the built-in color.
        assert_eq!(
            color("comment"),
            Some(Palette::default().color(role("syntax.comment").unwrap(), mode))
        );
    }
}

#[test]
fn imports_repr_from_pinned_web_export_and_standalone_vscode_jsonc() {
    let upstream = import_theme(
        r##"{
        "version":1, "name":"Harbor", "appearance":"dark",
        "colors":{"canvas":"oklch(0.627955 0.257683 29.234)","messageSurface":"#468"},
        "css":":root { --app-theme-focus: #123456; }"
    }"##,
    )
    .unwrap();
    let dark = ThemeMode::Dark;
    assert_eq!(hex(&upstream, dark, "ui.background"), "#ff0000");
    assert_eq!(hex(&upstream, dark, "surface.message"), "#446688");
    assert_eq!(hex(&upstream, dark, "ui.ring"), "#123456");

    let vscode = import_theme(
        r##"{
        // A self-contained VS Code theme.
        "name":"Harbor // synthetic",
        "colors": { "editor.background":"#17212c", /* note */
            "sideBar.background":"#27333f", "terminal.ansiBrightGreen":"#59d794",
            "editorLineNumber.foreground":"#5c6773",
        },
    }"##,
    )
    .unwrap();
    assert_eq!(vscode.name, "Harbor // synthetic");
    assert_eq!(vscode.primary, ThemeMode::Dark);
    assert_eq!(hex(&vscode, dark, "ui.sidebar.background"), "#27333f");
    assert_eq!(hex(&vscode, dark, "terminal.bright_green"), "#59d794");
    assert_eq!(hex(&vscode, dark, "editor.background"), "#17212c");
    assert_eq!(hex(&vscode, dark, "editor.line_number"), "#5c6773");
}

#[test]
fn vscode_token_colors_pick_the_rule_vscode_would() {
    let theme = import_theme(
        r##"{
        "type": "dark",
        "colors": {"editor.background": "#17212c"},
        "tokenColors": [
            {"settings": {"foreground": "#eeeeee", "background": "#17212c"}},
            {"scope": "keyword", "settings": {"foreground": "#ff0000"}},
            {"scope": "keyword.control", "settings": {"foreground": "#00ff00"}},
            {"scope": "keyword", "settings": {"foreground": "#0000ff"}},
            {"scope": ["string", "comment"], "settings": {"foreground": "#a0a0a0"}},
            {"scope": "comment, meta.tag", "settings": {"foreground": "#606060", "fontStyle": "italic"}},
            {"scope": "source.js entity.name.function", "settings": {"foreground": "#123456"}},
            {"scope": "entity.name.function", "settings": {"foreground": "not a color"}},
            {"scope": "variable", "settings": {"foreground": "#c0c0c0"}}
        ]
    }"##,
    )
    .unwrap();
    let dark = ThemeMode::Dark;
    let palette = theme.palette(dark).unwrap();
    let set = |token| {
        palette
            .0
            .get(&role(token).unwrap())
            .map(|color| color.hex())
    };
    // The most specific selector wins over a later, broader one.
    assert_eq!(set("syntax.keyword").as_deref(), Some("#00ff00"));
    // Of two as specific, the later one wins.
    assert_eq!(set("syntax.operator").as_deref(), Some("#0000ff"));
    assert_eq!(set("syntax.string").as_deref(), Some("#a0a0a0"));
    assert_eq!(set("syntax.comment").as_deref(), Some("#606060"));
    // A broader scope colors the narrower roles under it.
    assert_eq!(set("syntax.property").as_deref(), Some("#c0c0c0"));
    assert_eq!(set("syntax.variable.special").as_deref(), Some("#c0c0c0"));
    // Selectors with a parent scope and colors VS Code ignores are skipped,
    // so the role keeps tern's color.
    assert_eq!(set("syntax.function"), None);
    assert_eq!(set("syntax.tag"), None);
}

#[test]
fn invalid_imports_return_actionable_errors() {
    let cases = [
        ("[", Error::Json),
        (r#"{"version":3}"#, Error::Version),
        (
            r#"{"version":2,"name":"","appearance":"light","colors":{}}"#,
            Error::Name,
        ),
        (
            r#"{"version":2,"name":"A","appearance":"sepia","colors":{}}"#,
            Error::Mode,
        ),
        (
            r#"{"version":2,"name":"A","appearance":"light","colors":[]}"#,
            Error::Colors,
        ),
        (
            r#"{"version":2,"name":"A","appearance":"dark","colors":{"ui.foreground":"url(example)"}}"#,
            Error::Color("ui.foreground".into()),
        ),
        (
            r##"{"version":2,"name":"A","appearance":"dark","colors":{"dummy":"#fff"}}"##,
            Error::Role("dummy".into()),
        ),
        (
            r##"{"version":2,"name":"A","appearance":"dark","colors":{"canvas":"#fff"}}"##,
            Error::Role("canvas".into()),
        ),
        (
            r##"{"version":1,"name":"A","appearance":"dark","colors":{"syntax.keyword":"#fff"}}"##,
            Error::Role("syntax.keyword".into()),
        ),
        (
            r##"{"version":2,"name":"A","appearance":"dark","colors":{"ui.background":"#fff"},"variants":{"dark":{"ui.background":"#000"}}}"##,
            Error::Mode,
        ),
        (
            r##"{"version":2,"name":"A","appearance":"dark","colors":{"terminal.green":"#0f08"}}"##,
            Error::Color("terminal.green".into()),
        ),
        (
            r##"{"version":1,"name":"A","appearance":"dark","colors":{"highlight.hidden":"#fff"}}"##,
            Error::Colors,
        ),
        (
            r#"{"name":"VS Code","include":"./other.json","colors":{}}"#,
            Error::VsCodeBackground,
        ),
    ];
    for (source, error) in cases {
        assert_eq!(import_theme(source), Err(error), "{source}");
    }
    assert_eq!(
        import_theme(&" ".repeat(MAX_THEME_BYTES + 1)),
        Err(Error::TooLarge)
    );
}

#[test]
fn css_edits_are_literal_and_round_trip_every_native_token() {
    let mut palette = Palette::default();
    for role in roles() {
        palette
            .set(*role, Color::parse("#203040").unwrap())
            .unwrap();
    }
    assert_eq!(
        Palette::from_declarations(&palette.declarations()),
        Ok(palette)
    );
    assert_eq!(
        Palette::from_declarations("div { color: red; }"),
        Err(Error::Css)
    );
    assert_eq!(
        Palette::from_declarations(":root { --ui-background: var(--red); }"),
        Err(Error::Color("ui.background".into()))
    );
    assert_eq!(Palette::from_declarations(""), Ok(Palette::default()));
}

#[test]
fn css_reads_version_one_and_web_names() {
    let palette = Palette::from_declarations(
        "--background: #111111; --surfaces-message: #222222;
         --highlight-editor-background: #333333; --app-theme-focus: #444444;
         --highlight-predictive: #555555; --syntax-keyword: #666666;",
    )
    .unwrap();
    let set = |token| {
        palette
            .0
            .get(&role(token).unwrap())
            .map(|color| color.hex())
    };
    assert_eq!(set("ui.background").as_deref(), Some("#111111"));
    assert_eq!(set("surface.message").as_deref(), Some("#222222"));
    assert_eq!(set("editor.background").as_deref(), Some("#333333"));
    assert_eq!(set("ui.ring").as_deref(), Some("#444444"));
    assert_eq!(set("syntax.keyword").as_deref(), Some("#666666"));
    assert_eq!(palette.0.len(), 5);
    assert_eq!(
        palette.declarations(),
        "--ui-background: #111111;\n--ui-ring: #444444;\n--surface-message: #222222;\n\
         --editor-background: #333333;\n--syntax-keyword: #666666;\n"
    );
}

#[test]
fn editable_roles_round_trip() {
    for mode in MODES {
        let mut palette = Palette::default();
        for &entry in roles() {
            assert_eq!(role(&entry.token()), Some(entry));
            if let Some(legacy) = entry.legacy_token() {
                assert_eq!(legacy_role(&legacy), Some(Some(entry)));
            }
            let _ = palette.color(entry, mode);
            let hex = if entry.namespace() == Namespace::Terminal {
                "#203040"
            } else {
                "#20304080"
            };
            palette.set(entry, Color::parse(hex).unwrap()).unwrap();
        }
        palette.config(mode, "테스트");
    }
}

#[test]
fn every_role_has_one_name_in_each_form() {
    let tokens: HashSet<String> = roles().iter().map(|role| role.token()).collect();
    let css: HashSet<String> = tokens.iter().map(|token| css_key(token)).collect();
    assert_eq!(tokens.len(), roles().len());
    assert_eq!(css.len(), roles().len());
    for namespace in Namespace::ALL {
        assert!(
            roles().iter().any(|role| role.namespace() == namespace),
            "{namespace:?} has no roles"
        );
    }
    for role in roles() {
        assert!(
            role.token()
                .starts_with(&format!("{}.", role.namespace().prefix()))
        );
        // A version 1 CSS name never reads as another role's version 2 one.
        if let Some(legacy) = role.legacy_token() {
            assert_eq!(css_role(&css_key(&legacy)), Some(Some(*role)));
        }
    }
}

#[test]
fn built_in_themes_have_the_same_literal_roles_in_light_and_dark() {
    let light = theme_entry(super::super::LIGHT);
    let dark = theme_entry(super::super::DARK);
    for namespace in Namespace::ALL {
        let colors = |entry| -> BTreeSet<&str> {
            namespace
                .colors(entry)
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, value)| {
                    let color = if namespace == Namespace::Syntax {
                        &value["color"]
                    } else {
                        *value
                    };
                    !color.is_null()
                })
                .filter(|(key, _)| namespace != Namespace::Editor || *key != "syntax")
                .map(|(key, _)| key.as_str())
                .collect()
        };
        assert_eq!(colors(light), colors(dark), "{namespace:?}");
        for key in colors(light) {
            let role = Role { namespace, key };
            assert!(roles().contains(&role), "{namespace:?} {key}");
            for entry in [light, dark] {
                let value = role.value(entry).as_str().unwrap();
                assert!(Color::parse(value).is_some(), "{key} is {value}");
            }
        }
    }
    for token in RETIRED {
        let key = token.strip_prefix("highlight.").unwrap();
        assert!(light["highlight"].get(key).is_none() && dark["highlight"].get(key).is_none());
    }
}
