use super::*;

#[test]
fn native_theme_round_trips_with_both_appearances() {
    let source = r##"{
        "version":1, "name":"Harbor", "appearance":"light",
        "colors":{"background":"#def","surfaces.message":"#aabbcc"},
        "variants":{"dark":{"background":"#17212c","terminal.green":"#37bd81"}}
    }"##;
    let theme = import_theme(source).unwrap();
    assert_eq!(CustomTheme::from_json(&theme.to_json()).unwrap(), theme);
    let color = |mode, key| {
        theme
            .palette(mode)
            .unwrap()
            .color(role(key).unwrap(), mode)
            .hex()
    };
    assert_eq!(color(ThemeMode::Light, "background"), "#ddeeff");
    assert_eq!(color(ThemeMode::Dark, "terminal.green"), "#37bd81");
    assert_ne!(
        color(ThemeMode::Light, "foreground"),
        color(ThemeMode::Dark, "foreground")
    );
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
    let palette = upstream.palette(ThemeMode::Dark).unwrap();
    let color = |key| palette.color(role(key).unwrap(), ThemeMode::Dark).hex();
    assert_eq!(color("background"), "#ff0000");
    assert_eq!(color("surfaces.message"), "#446688");
    assert_eq!(color("ring"), "#123456");

    let vscode = import_theme(
        r##"{
        // A self-contained VS Code theme.
        "name":"Harbor // synthetic",
        "colors": { "editor.background":"#17212c", /* note */
            "sideBar.background":"#27333f", "terminal.ansiBrightGreen":"#59d794",
        },
    }"##,
    )
    .unwrap();
    assert_eq!(vscode.name, "Harbor // synthetic");
    assert_eq!(vscode.primary, ThemeMode::Dark);
    let palette = vscode.palette(vscode.primary).unwrap();
    assert_eq!(
        palette
            .color(role("sidebar.background").unwrap(), vscode.primary)
            .hex(),
        "#27333f"
    );
    assert_eq!(
        palette
            .color(role("terminal.bright_green").unwrap(), vscode.primary)
            .hex(),
        "#59d794"
    );
}

#[test]
fn invalid_imports_return_actionable_errors() {
    let cases = [
        ("[", Error::Json),
        (r#"{"version":2}"#, Error::Version),
        (
            r#"{"version":1,"name":"","appearance":"light","colors":{}}"#,
            Error::Name,
        ),
        (
            r#"{"version":1,"name":"A","appearance":"sepia","colors":{}}"#,
            Error::Mode,
        ),
        (
            r#"{"version":1,"name":"A","appearance":"light","colors":[]}"#,
            Error::Colors,
        ),
        (
            r#"{"version":1,"name":"A","appearance":"dark","colors":{"foreground":"url(example)"}}"#,
            Error::Color("foreground".into()),
        ),
        (
            r##"{"version":1,"name":"A","appearance":"dark","colors":{"dummy":"#fff"}}"##,
            Error::Role("dummy".into()),
        ),
        (
            r##"{"version":1,"name":"A","appearance":"dark","colors":{"background":"#fff"},"variants":{"dark":{"background":"#000"}}}"##,
            Error::Mode,
        ),
        (
            r##"{"version":1,"name":"A","appearance":"dark","colors":{"terminal.green":"#0f08"}}"##,
            Error::Color("terminal.green".into()),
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
        Palette::from_declarations(":root { --background: var(--red); }"),
        Err(Error::Color("background".into()))
    );
    assert_eq!(Palette::from_declarations(""), Ok(Palette::default()));
}

#[test]
fn editable_roles_round_trip() {
    for mode in MODES {
        let mut palette = Palette::default();
        for &entry in roles() {
            assert_eq!(role(&entry.token()), Some(entry));
            let _ = palette.color(entry, mode);
            let hex = if entry.group() == "terminal" {
                "#203040"
            } else {
                "#20304080"
            };
            palette.set(entry, Color::parse(hex).unwrap()).unwrap();
        }
        palette.config(mode, "테스트");
    }
}
