//! The whole order of one list, in each way it can be sorted.

use super::*;

/// Settled at the same time as another, and changed at `hour`.
fn settled(id: &str, hour: u8) -> ThreadShell {
    thread(
        id,
        "tern",
        json!({"settledOverride": "settled", "settledAt": at(4), "updatedAt": at(hour)}),
    )
}

fn snoozed(id: &str, until: &str, hour: u8) -> ThreadShell {
    let until = json!({"snoozedUntil": until, "updatedAt": at(hour), "title": format!("nap {id}")});
    thread(id, "prism", until)
}

/// Threads in every place, more than one of most with the same time.
fn full() -> Shell {
    let shared = |root: &str| json!({"repositoryIdentity": {"canonicalKey": "github.com/me/tern", "rootPath": root}});
    let authored = |created: u8, wrote: u8| json!({"createdAt": at(created), "latestUserAuthoredMessageAt": at(wrote)});
    let working = |status: &str, extra: Value| {
        let mut working = json!({"status": status});
        working
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        working
    };
    let mut aside = thread("aside", "tern", authored(20, 23));
    aside.lineage = merged(
        json!({"relationshipToParent": "subagent"}),
        json!({"parentThreadId": "t1"}),
    );
    shell(
        vec![
            project(
                "empty",
                "Empty",
                json!({"updatedAt": at(6), "createdAt": at(1)}),
            ),
            project("tree", "tern tree", shared("/work/tern")),
            project("tern", "tern", shared("/work/tern")),
            project("prism", "prism", json!({})),
            project("gone", "gone", json!({"archivedAt": at(1)})),
        ],
        vec![
            thread("t1", "tern", authored(1, 9)),
            thread("t2", "tree", authored(5, 8)),
            // The same times as the one before, so the id decides.
            thread("t0", "tern", authored(5, 8)),
            // Nobody wrote in it: it counts from its creation.
            thread("t3", "tern", json!({"createdAt": at(7)})),
            thread("lost", "gone", authored(9, 22)),
            aside,
            thread("p1", "prism", authored(8, 2)),
            thread(
                "p2",
                "prism",
                json!({"createdAt": "soon", "updatedAt": at(3)}),
            ),
            thread("w1", "tern", working("running", authored(2, 3))),
            thread(
                "w2",
                "prism",
                working("starting", json!({"latestRunRequestedAt": at(10)})),
            ),
            // It waits for what it left running, and was asked before it was made.
            thread(
                "w3",
                "prism",
                working(
                    "completed",
                    json!({
                        "createdAt": at(10), "latestUserAuthoredMessageAt": at(1),
                        "pendingBackgroundTasks": [{"taskId": "a", "kind": "command", "awaited": true}],
                    }),
                ),
            ),
            thread(
                "pin new",
                "tern",
                json!({"pinnedAt": at(1), "createdAt": at(6)}),
            ),
            thread(
                "pin old",
                "tern",
                json!({"pinnedAt": at(3), "createdAt": at(2)}),
            ),
            thread(
                "pin z",
                "prism",
                json!({"pinnedAt": at(1), "pinOrderKey": "z"}),
            ),
            thread(
                "pin b",
                "prism",
                json!({"pinnedAt": at(1), "pinOrderKey": "b", "status": "running"}),
            ),
            thread(
                "pin a",
                "tern",
                json!({"pinnedAt": at(1), "pinOrderKey": "b"}),
            ),
            settled("done late", 2),
            settled("done first", 1),
            // As the one before in all, so the server's order decides.
            settled("done also", 1),
            thread(
                "done last",
                "tern",
                json!({"settledOverride": "settled", "settledAt": at(5)}),
            ),
            // Nobody knows when.
            thread(
                "done once",
                "tern",
                json!({"settledOverride": "settled", "pinnedAt": at(1)}),
            ),
            snoozed("for good", "9999-12-31T23:59:59.999Z", 23),
            snoozed("s2", "2026-12-01T00:00:00.000Z", 1),
            snoozed("s1", "2026-12-01T00:00:00.000Z", 1),
            snoozed("s3", "2026-12-01T00:00:00.000Z", 2),
            // That ended, so it is back in its group.
            snoozed("awake", "2026-11-30T02:00:00.000Z", 1),
        ],
    )
}

/// The cards of the threads at work, by when each was asked for it or made.
const WORKING: [&str; 3] = ["W:w2", "W:w3", "W:w1"];
/// The pinned threads: those arranged by hand, then the newest first.
const PINNED: [&str; 6] = [
    "Pinned",
    "T:pin a",
    "T:pin b",
    "T:pin z",
    "T:pin new",
    "T:pin old",
];
/// The shelves while they are open: the soonest to wake, then the last settled.
const SHELVES: [&str; 11] = [
    "Snoozed(4)",
    "T:s3",
    "T:s2",
    "T:s1",
    "T:for good",
    "Settled(5)",
    "T:done last",
    "T:done late",
    "T:done first",
    "T:done also",
    "T:done once",
];

#[test]
fn a_list_has_the_same_order_as_ever_in_each_way_to_sort() {
    let shell = full();
    let mut fixture = Fixture {
        shelves: Shelves {
            snoozed: true,
            settled: true,
        },
        ..Fixture::default()
    };
    let ordered = |fixture: &Fixture, groups: &[&str]| {
        let working: &[&str] = match fixture.settings.working_shelf {
            true => &WORKING,
            false => &[],
        };
        let list = [working, &PINNED, groups, &SHELVES].concat();
        assert_eq!(shown(&shell, &fixture.view()), list);
    };
    let by_message = [
        "G:tern(4)",
        "T:t1",
        "T:t0",
        "T:t2",
        "T:t3",
        "G:Empty(0)",
        "G:prism(3)",
        "T:p2",
        "T:p1",
        "T:awake",
    ];
    ordered(&fixture, &by_message);

    fixture.settings.thread_sort = ThreadSort::CreatedAt;
    ordered(
        &fixture,
        &[
            "G:tern(4)",
            "T:t3",
            "T:t0",
            "T:t2",
            "T:t1",
            "G:Empty(0)",
            "G:prism(3)",
            "T:p1",
            "T:p2",
            "T:awake",
        ],
    );

    fixture.settings = SidebarSettings::default();
    fixture.settings.project_sort = ProjectSort::CreatedAt;
    ordered(
        &fixture,
        &[
            "G:prism(3)",
            "T:p2",
            "T:p1",
            "T:awake",
            "G:tern(4)",
            "T:t1",
            "T:t0",
            "T:t2",
            "T:t3",
            "G:Empty(0)",
        ],
    );

    fixture.settings = SidebarSettings::default();
    fixture.settings.working_shelf = false;
    ordered(
        &fixture,
        &[
            "G:tern(5)",
            "T:t1",
            "T:t0",
            "T:t2",
            "T:t3",
            "T:w1",
            "G:Empty(0)",
            "G:prism(5)",
            "T:p2",
            "T:p1",
            "T:w3",
            "T:awake",
            "T:w2",
        ],
    );

    fixture.settings = SidebarSettings::default();
    fixture.settings.grouping = Grouping::Separate;
    ordered(
        &fixture,
        &[
            "G:tern(3)",
            "T:t1",
            "T:t0",
            "T:t3",
            "G:tern tree(1)",
            "T:t2",
            "G:Empty(0)",
            "G:prism(3)",
            "T:p2",
            "T:p1",
            "T:awake",
        ],
    );

    // Folded shelves say how many they hold.
    fixture.settings = SidebarSettings::default();
    fixture.shelves = Shelves::default();
    let folded = [
        &WORKING[..],
        &PINNED,
        &by_message,
        &["Snoozed(4)", "Settled(5)"],
    ];
    assert_eq!(shown(&shell, &fixture.view()), folded.concat());
}

#[test]
fn a_search_has_the_order_of_the_list_it_narrows() {
    let shell = full();
    let mut fixture = Fixture {
        query: "nap".into(),
        ..Fixture::default()
    };
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:prism(1)",
            "T:awake",
            "Snoozed(4)",
            "T:s3",
            "T:s2",
            "T:s1",
            "T:for good"
        ]
    );
    fixture.query = "t".into();
    assert_eq!(
        shown(&shell, &fixture.view()),
        [
            "G:tern(4)",
            "T:t1",
            "T:t0",
            "T:t2",
            "T:t3",
            "Settled(3)",
            "T:done last",
            "T:done late",
            "T:done first"
        ]
    );
}

#[test]
fn what_opens_after_a_settled_thread_follows_it_in_the_list() {
    let shell = full();
    let fixture = Fixture::default();
    let after = |id: &str| {
        let row = shell.threads.iter().find(|row| row.id.0 == id).unwrap();
        let next = shell.after_settling_in(row, std::slice::from_ref(&row.id), &fixture.view());
        next.map(|id| id.0)
    };
    for (settled, next) in [
        ("w2", Some("w3")),
        ("w1", Some("pin a")),
        ("pin old", Some("t1")),
        ("t3", Some("p2")),
        ("awake", Some("w2")),
        // Nothing lists these.
        ("lost", None),
        ("aside", None),
        ("done last", None),
    ] {
        assert_eq!(after(settled).as_deref(), next, "{settled}");
    }
}
