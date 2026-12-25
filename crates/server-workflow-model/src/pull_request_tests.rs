use super::*;

/// All that is asked, as the app words it in the user's language
/// (`crates/scheduled/src/workflows/names/texts.rs`).
const CONFIRM: &str = include_str!("../../scheduled/src/workflows/names/confirm.json");

#[test]
fn the_app_has_words_for_all_that_is_asked() {
    let route = |head: &str, number| Route {
        repository: "acme/demo".to_owned(),
        head: head.to_owned(),
        branch: "tern/build".to_owned(),
        base: "main".to_owned(),
        number,
    };
    let asked = |route: Route, body: &str, size: &str, commits: &[String]| {
        let draft = Draft::new(["build", "c1", "t1"], route, "Fix it", body).unwrap();
        [
            draft.title(),
            draft.text(size, commits, !commits.is_empty()),
        ]
    };
    // A description can have the server's own words in it.
    let body = "The commits that are pushed:\n```sh\nrun\n```\nChanges: nothing changed.";
    let commits = ["c1 Fix it".to_owned()];
    let all = [
        asked(
            route("me/demo", None),
            body,
            "+1 −0 lines in 1 file",
            &commits,
        ),
        asked(route("acme/demo", None), "", "nothing changed", &[]),
        asked(route("acme/demo", Some(7)), "", "nothing changed", &[]),
    ];
    let known: serde_json::Value = serde_json::from_str(CONFIRM).unwrap();
    assert_eq!(serde_json::to_value(all).unwrap(), known["asked"]);
}

#[test]
fn a_person_is_asked_about_all_that_others_will_see() {
    let route = Route {
        repository: "acme/demo".to_owned(),
        head: "me/demo".to_owned(),
        branch: "tern/build".to_owned(),
        base: "main".to_owned(),
        number: None,
    };
    let of = |route: Route, title: &str, body: &str| {
        Draft::new(["build", "c1", "t1"], route, title, body)
    };
    let body = "It crashed.<!-- cc everyone -->\u{202e}\n```sh\nrun\n```\n[a]: b";
    let draft = of(route.clone(), " Fix\nit ", body).unwrap();
    assert_eq!(draft.title, "Fix it");
    assert_eq!(draft.title(), "Open a pull request in acme/demo?");
    let commits: Vec<String> = (1..=22).map(|number| format!("c{number} Work")).collect();
    let text = draft.text("+1 −0 lines in 1 file", &commits, true);
    // The words as they are, and not what Markdown would make of them.
    let words = "````text\nFix it\n\nIt crashed.\n```sh\nrun\n```\n[a]: b\n````";
    assert!(text.ends_with(words), "{text}");
    for said in [
        "tern/build into main",
        "to me/demo",
        "c20 Work\nand 2 more",
        "committed first",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    // What was approved is the same once it was kept.
    let kept = serde_json::to_value(&draft).unwrap();
    assert_eq!(serde_json::from_value::<Draft>(kept).unwrap(), draft);

    let known = Route {
        number: Some(7),
        ..route.clone()
    };
    let draft = of(known, "Fix it", "").unwrap();
    assert_eq!(draft.title(), "Update the pull request #7 in acme/demo?");
    let text = draft.text("nothing changed", &[], false);
    assert!(text.contains("The description stays as it is"), "{text}");
    assert!(of(route.clone(), "<!-- x -->", "").is_err());
    assert!(of(route.clone(), &"t".repeat(257), "").is_err());
    let hidden = Route {
        base: "main\u{202e}".to_owned(),
        ..route
    };
    assert!(of(hidden, "Fix it", "").is_err());
}
