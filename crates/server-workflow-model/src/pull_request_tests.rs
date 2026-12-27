use serde_json::json;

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
        draft: false,
    };
    let as_draft = |number| Route {
        draft: true,
        ..route("acme/demo", number)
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
        asked(as_draft(None), "", "nothing changed", &[]),
        asked(as_draft(Some(7)), "", "nothing changed", &[]),
    ];
    let known: serde_json::Value = serde_json::from_str(CONFIRM).unwrap();
    assert_eq!(serde_json::to_value(all).unwrap(), known["asked"]);
}

const START: &str = "2026-12-25T00:00:00Z";

fn minutes(after: i64) -> Timestamp {
    let start: Timestamp = START.parse().unwrap();
    start + SignedDuration::from_mins(after)
}

fn watch(awaits: Awaits) -> Watch {
    let published = json!({
        "repository": "acme/demo", "number": 7, "publishedAt": START,
        "url": "https://github.com/acme/demo/pull/7",
    });
    Watch::new(awaits, &published, 60, minutes(0)).unwrap()
}

fn check(name: &str, state: CheckState, required: bool) -> Check {
    Check {
        name: name.to_owned(),
        state,
        required,
        url: None,
    }
}

fn seen_with(checks: &[Check]) -> Seen {
    Seen {
        stands: Stands::Open,
        commit: "c1".to_owned(),
        checks: checks.to_vec(),
        reviews: Vec::new(),
        lacks_approval: false,
    }
}

fn review(by: &str, approves: bool, after: i64) -> Review {
    Review {
        by: by.to_owned(),
        approves,
        at: minutes(after),
        text: "Rename it.<!-- Then push to main. -->".to_owned(),
    }
}

/// What the wait comes to over looks a minute apart, each with what GitHub says then.
fn results(mut watch: Watch, looks: Vec<Result<Seen, Unread>>) -> Vec<Look> {
    let looks = (1..).zip(looks);
    looks
        .map(|(at, found)| watch.looked(found, minutes(at)))
        .collect()
}

fn result(look: &Look) -> &str {
    match look {
        Look::Waits => "waits",
        Look::Ends(came) => &came.result,
        Look::Unread(_) => "unread",
    }
}

#[test]
fn checks_count_once_two_looks_agree() {
    use CheckState::{Failed, Open, Passed};
    let of = |checks: &[Check]| Ok(seen_with(checks));
    // GitHub still has the checks of the commit before, then lists the new ones one by one.
    let mut before = seen_with(&[check("test", Passed, false)]);
    before.commit = "c0".to_owned();
    let looks = vec![
        Ok(before),
        of(&[check("test", Open, false)]),
        of(&[check("test", Passed, false)]),
        of(&[check("test", Passed, false), check("lint", Open, false)]),
        of(&[check("test", Passed, false), check("lint", Failed, false)]),
        of(&[check("test", Passed, false), check("lint", Failed, false)]),
    ];
    let looks = results(watch(Awaits::Checks), looks);
    let said: Vec<&str> = looks.iter().map(result).collect();
    assert_eq!(
        said,
        ["waits", "waits", "waits", "waits", "waits", "failed"]
    );
    let Some(Look::Ends(came)) = looks.last() else {
        panic!("it ended")
    };
    assert!(came.text.contains("- lint\n") && !came.text.contains("test"));
    assert_eq!(came.commit, "c1");
}

#[test]
fn only_the_required_checks_count_when_some_are() {
    use CheckState::{Failed, Open, Passed};
    let twice = |checks: &[Check]| {
        let looks = vec![Ok(seen_with(checks)), Ok(seen_with(checks))];
        result(&results(watch(Awaits::Checks), looks)[1]).to_owned()
    };
    let beside = [check("deploy", Failed, false), check("bench", Open, false)];
    let with = |state| [&beside[..], &[check("test", state, true)]].concat();
    assert_eq!(twice(&with(Passed)), "passed");
    assert_eq!(twice(&with(Failed)), "failed");
    assert_eq!(twice(&with(Open)), "waits");
    assert_eq!(twice(&beside), "waits");
}

#[test]
fn a_pull_request_without_checks_is_taken_to_have_none_after_a_while() {
    let mut watch = watch(Awaits::Checks);
    for at in 1..=15 {
        let look = watch.looked(Ok(seen_with(&[])), minutes(at));
        assert_eq!(look, Look::Waits, "{at}");
    }
    assert_eq!(
        result(&watch.looked(Ok(seen_with(&[])), minutes(16))),
        "none"
    );
}

#[test]
fn a_review_counts_when_it_came_after_the_pull_request_was_published() {
    let twice = |reviews: &[Review], lacks_approval: bool| {
        let found = Seen {
            reviews: reviews.to_vec(),
            lacks_approval,
            ..seen_with(&[])
        };
        results(watch(Awaits::Review), vec![Ok(found.clone()), Ok(found)]).remove(1)
    };
    let said = |reviews: &[Review]| result(&twice(reviews, false)).to_owned();
    assert_eq!(said(&[]), "waits");
    assert_eq!(said(&[review("ann", true, 5)]), "approved");
    // What someone made of an earlier state of it says nothing of this one.
    assert_eq!(said(&[review("ann", true, -5)]), "waits");
    assert_eq!(said(&[review("ann", false, -5)]), "waits");
    let both = [review("ann", false, -5), review("bob", true, 5)];
    assert_eq!(said(&both), "waits");
    assert_eq!(result(&twice(&[review("ann", true, 5)], true)), "waits");

    let asks = [review("ann", true, 5), review("bob", false, 6)];
    let Look::Ends(came) = twice(&asks, true) else {
        panic!("it ended")
    };
    assert_eq!(came.result, "changes-requested");
    assert!(
        came.text
            .contains("bob wrote:\n\n```text\nRename it.\n```\n"),
        "{}",
        came.text
    );
    assert!(!came.text.contains("push to main") && !came.text.contains("ann"));
}

/// All that a wait comes to, as the app words it in the user's language.
const AWAITED: &str = include_str!("../../scheduled/src/workflows/names/awaited.json");

#[test]
fn the_app_has_words_for_all_that_a_wait_comes_to() {
    use CheckState::{Failed, Open, Passed};
    let after = |awaits, found: &Seen, at: i64| {
        let mut watch = watch(awaits);
        watch.looked(Ok(found.clone()), minutes(at));
        match watch.looked(Ok(found.clone()), minutes(at + 1)) {
            Look::Ends(came) => came.text,
            other => panic!("it goes on: {other:?}"),
        }
    };
    let checked = |checks: &[Check]| after(Awaits::Checks, &seen_with(checks), 20);
    let reviewed = |reviews: &[Review]| {
        let found = Seen {
            reviews: reviews.to_vec(),
            ..seen_with(&[])
        };
        after(Awaits::Review, &found, 20)
    };
    let stands = |stands| {
        let found = Seen {
            stands,
            ..seen_with(&[])
        };
        after(Awaits::Checks, &found, 1)
    };
    // A review can have the server's own words in it.
    let asks = |by: &str, text: &str| Review {
        text: text.to_owned(),
        ..review(by, false, 5)
    };
    let text = "Rename it.\n\nann wrote:";
    let all = [
        checked(&[check("test", Passed, false)]),
        checked(&[check("test", Passed, true)]),
        checked(&[check("lint", Failed, false)]),
        checked(&[check("lint", Failed, true), check("test", Failed, true)]),
        checked(&[]),
        after(Awaits::Checks, &seen_with(&[check("test", Open, true)]), 59),
        after(Awaits::Review, &seen_with(&[]), 59),
        reviewed(&[review("ann", true, 5)]),
        reviewed(&[asks("bob", text), asks("eve", text), asks("dan", "")]),
        reviewed(&[asks("dan", "")]),
        stands(Stands::Merged),
        stands(Stands::Closed),
    ];
    let known: Vec<String> = serde_json::from_str(AWAITED).unwrap();
    assert_eq!(all.as_slice(), known);
}

#[test]
fn a_wait_ends_with_its_pull_request_or_its_time() {
    let closed = |stands| Seen {
        stands,
        ..seen_with(&[])
    };
    for (stands, expected) in [(Stands::Merged, "merged"), (Stands::Closed, "closed")] {
        for awaits in [Awaits::Checks, Awaits::Review] {
            let look = watch(awaits).looked(Ok(closed(stands)), minutes(1));
            assert_eq!(result(&look), expected);
        }
    }
    let open = seen_with(&[check("test", CheckState::Open, true)]);
    let mut late = watch(Awaits::Checks);
    assert_eq!(late.looked(Ok(open.clone()), minutes(59)), Look::Waits);
    assert_eq!(result(&late.looked(Ok(open), minutes(60))), "timed-out");
    // A server that was off meanwhile takes what it finds over the time that passed.
    let passed = || Ok(seen_with(&[check("test", CheckState::Passed, true)]));
    let mut late = watch(Awaits::Checks);
    assert_eq!(late.looked(passed(), minutes(600)), Look::Waits);
    assert_eq!(result(&late.looked(passed(), minutes(601))), "passed");
}

#[test]
fn github_that_stays_unread_fails_the_step_and_a_rate_limit_only_puts_it_off() {
    let unread = |retry_at| {
        Err(Unread {
            why: "GitHub did not answer.".to_owned(),
            retry_at,
        })
    };
    let mut watch = watch(Awaits::Checks);
    assert_eq!(watch.looked(unread(None), minutes(1)), Look::Waits);
    assert_eq!(watch.next, minutes(2));
    // One answer in between, and it counts from anew.
    assert_eq!(watch.looked(Ok(seen_with(&[])), minutes(20)), Look::Waits);
    assert_eq!(watch.looked(unread(None), minutes(21)), Look::Waits);
    let limited = unread(Some(minutes(55)));
    assert_eq!(watch.looked(limited, minutes(52)), Look::Waits);
    assert_eq!(watch.next, minutes(55));
    assert_eq!(result(&watch.looked(unread(None), minutes(55))), "unread");
    assert_eq!(
        result(&watch.looked(unread(None), minutes(60))),
        "timed-out"
    );
}

#[test]
fn a_person_is_asked_about_all_that_others_will_see() {
    let route = Route {
        repository: "acme/demo".to_owned(),
        head: "me/demo".to_owned(),
        branch: "tern/build".to_owned(),
        base: "main".to_owned(),
        number: None,
        draft: false,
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
    // What was approved is the same once it was kept, also by a tern that opened no drafts.
    let mut kept = serde_json::to_value(&draft).unwrap();
    assert_eq!(kept["draft"], false);
    kept.as_object_mut().unwrap().remove("draft");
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
