//! Which pages are open, which lies over which, and what of them ends with what.

use std::cmp::Ordering;

use tern_connections::node::NoNode;
use tern_protocol::ids::ThreadId;

use super::super::super::LayerId;
use super::*;

const PULLS: Layer = Layer::Listing(ListingKind::Pulls);
const ISSUES: Layer = Layer::Listing(ListingKind::Issues);
/// The lowest first. The first four have the conversation's place, one at a time.
const EACH: [Layer; 6] = [
    Layer::Archive,
    PULLS,
    ISSUES,
    Layer::Workflows,
    Layer::Settings,
    Layer::Usage,
];

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn open(layer: Layer) -> Input {
    Input::Pages(PageChange::Open(layer))
}

fn close(layer: Layer) -> Input {
    Input::Pages(PageChange::Close(layer))
}

fn is_in_place(layer: Layer) -> bool {
    layer < Layer::Settings
}

/// A window on the thread `a` of the first of two servers.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.follow(AWAY, "token");
    window.take(Input::ServerShown(key(HOME)));
    say_all(&mut window, home);
    window.take(Input::Select(Some(id("a"))));
    (window, home)
}

impl Window {
    fn layers(&self) -> Vec<Layer> {
        let layers: Vec<_> = self.state.layers().map(|(layer, _)| layer).collect();
        assert!(layers.is_sorted_by(|one, other| one.cmp(other) == Ordering::Less));
        let open = self.state.open().layers;
        assert_eq!(open, self.state.layers().collect::<Vec<_>>());
        layers
    }

    fn id_of(&self, layer: Layer) -> LayerId {
        self.state.layer_id(layer).unwrap()
    }
}

/// How often `out` has the window let go of what was open on the page of the workflows.
fn lets_go(out: &Out) -> usize {
    let effects = out.effects.iter();
    effects
        .filter(|effect| matches!(effect, Effect::WorkflowsLeft))
        .count()
}

#[test]
fn a_page_takes_the_place_of_another_and_the_settings_and_the_usage_lie_over_it() {
    for first in EACH {
        for second in EACH {
            let (mut window, _) = window();
            window.take(open(first));
            let before = window.id_of(first);
            window.take(open(second));
            // What covers the window makes way for the workflows.
            let takes_place =
                second == Layer::Workflows || (is_in_place(first) && is_in_place(second));
            let expected = if first == second || takes_place {
                vec![second]
            } else {
                vec![first.min(second), first.max(second)]
            };
            assert_eq!(window.layers(), expected, "{first:?}, {second:?}");
            if expected.contains(&first) {
                assert_eq!(window.id_of(first), before, "it stays as it is");
            }
            // Opened again it is another.
            window.take(close(second));
            assert!(!window.state.is_open(second));
            if first == second {
                window.take(open(second));
                assert_ne!(window.id_of(second), before);
            }
        }
    }
}

#[test]
fn what_the_window_goes_to_closes_the_page_in_its_place() {
    let ways: [fn() -> Input; 5] = [
        || Input::Select(Some(id("a"))),
        || Input::Select(Some(id("other"))),
        || Input::SelectUnlisted {
            thread: id("other"),
            title: "Other".into(),
            parent: None,
        },
        || new_thread("project"),
        || Input::Pages(PageChange::Leave),
    ];
    for way in ways {
        for layer in EACH {
            let (mut window, _) = window();
            window.take(open(layer));
            let out = window.take(way());
            assert_eq!(
                window.state.is_open(layer),
                !is_in_place(layer),
                "{layer:?}"
            );
            assert_eq!(lets_go(&out), usize::from(layer == Layer::Workflows));
            assert_eq!(lets_go(&window.take(way())), 0, "it was left already");
        }
    }
    // Leaving a thread shows none, so what is over it stays.
    let (mut window, _) = window();
    window.take(open(Layer::Archive));
    window.take(Input::Select(None));
    assert_eq!(window.layers(), [Layer::Archive]);
}

#[test]
fn only_what_is_of_the_server_ends_with_it() {
    for layer in EACH {
        let (mut window, _) = window();
        window.take(open(layer));
        let page = window.id_of(layer);
        let of_server = matches!(layer, Layer::Archive | Layer::Listing(_));
        window.take(Input::ServerLeft);
        assert_eq!(window.state.is_open(layer), !of_server, "{layer:?}");
        window.take(Input::ServerDropped(key(HOME)));
        if !of_server {
            assert_eq!(window.id_of(layer), page, "it shows the next one's");
        }
        // The form that adds a server has the place of the workflows.
        window.take(Input::ServerDropped(key(AWAY)));
        assert_eq!(
            window.state.is_open(layer),
            !is_in_place(layer),
            "{layer:?}"
        );
    }
}

#[test]
fn the_start_screen_has_the_place_of_all_but_the_settings() {
    for layer in EACH {
        let (mut window, _) = window();
        assert!(!window.state.covers_thread());
        window.take(open(layer));
        assert_eq!(window.state.covers_thread(), layer != Layer::Usage);
        assert_eq!(window.state.page_shows(), is_in_place(layer));
        window.take(Input::Locked(Some(NoNode::NotFound)));
        assert_eq!(window.state.is_open(layer), layer == Layer::Settings);
        assert!(window.state.page_shows() && window.state.covers_thread());
        window.take(close(Layer::Settings));
        // Its reason can be another one by now, which closes nothing again.
        window.take(open(Layer::Settings));
        window.take(Input::Locked(Some(NoNode::NotFound)));
        assert_eq!(window.layers(), [Layer::Settings]);
        window.take(Input::Locked(None));
        assert!(!window.state.page_shows());
    }
}

/// The row of `a`, as the thread of a step where it `is_step`.
fn step(sequence: u64, is_step: bool) -> Value {
    let mut row = rows("idle")["snapshot"]["threads"][0].clone();
    if is_step {
        row["lineage"]["workflowStep"] = json!(true);
        row["workflowRun"] = json!({
            "environmentId": "home", "runId": "run", "workflow": "review", "step": "read"
        });
    }
    json!({
        "kind": "thread.updated", "sequence": sequence, "location": "active", "thread": row
    })
}

#[test]
fn the_page_of_the_workflows_waits_behind_the_thread_of_a_step_alone() {
    let (mut window, home) = window();
    let stays = |window: &mut Window| {
        window.take(open(Layer::Workflows));
        let page = window.id_of(Layer::Workflows);
        window.take(Input::Select(Some(id("a"))));
        assert_eq!(window.state.open().workflows, None);
        window.take(Input::Pages(PageChange::StaysBehind(page)));
        let behind = window.state.open().workflows;
        assert!(behind.is_none_or(|behind| behind == page));
        assert!(window.layers().is_empty() && !window.state.covers_thread());
        behind
    };
    assert_eq!(stays(&mut window), None);
    window.shell(home, step(2, true));
    let page = stays(&mut window).unwrap();
    // It comes back as it was.
    window.take(open(Layer::Workflows));
    assert_eq!(window.id_of(Layer::Workflows), page);

    // Nothing is followed for it, so nothing is let go of.
    let ends: [fn() -> Input; 5] = [
        || Input::Select(Some(id("b"))),
        || close(Layer::Workflows),
        || open(Layer::Archive),
        || Input::ServerLeft,
        || Input::Locked(Some(NoNode::NotFound)),
    ];
    for end in ends {
        window.take(Input::Select(Some(id("a"))));
        assert!(stays(&mut window).is_some());
        assert_eq!(lets_go(&window.take(end())), 0);
        assert_eq!(window.state.open().workflows, None);
        window.take(close(Layer::Archive));
        window.take(Input::Locked(None));
    }
    // A page shows by then, so no thread has its place.
    window.take(Input::Select(Some(id("a"))));
    window.take(open(Layer::Archive));
    window.take(Input::Pages(PageChange::StaysBehind(page)));
    assert_eq!(window.state.open().workflows, None);
}

#[test]
fn the_panel_beside_a_listing_goes_with_it() {
    let (mut window, _) = window();
    let panel = |open| Input::Pages(PageChange::ListingPanel(open));
    window.take(panel(true));
    assert!(!window.state.listing_panel_open(), "there is no listing");
    window.take(open(PULLS));
    window.take(panel(true));
    assert!(window.state.listing_panel_open());
    window.take(open(ISSUES));
    assert!(!window.state.listing_panel_open());
    assert_eq!(window.state.listing(), Some(ListingKind::Issues));
}

#[test]
fn what_a_reset_credit_did_shows_until_the_page_closes() {
    let (mut window, _) = window();
    let asked = || {
        let instance = "codex".to_owned();
        Input::Pages(PageChange::ResetAsked { instance })
    };
    let says = |says: &str| Input::Pages(PageChange::ResetAnswered(says.into()));
    window.take(asked());
    window.take(open(Layer::Usage));
    assert_eq!(window.state.usage_reset(), None);
    window.take(asked());
    let outcome = |window: &Window| window.state.usage_reset().unwrap().outcome.clone();
    assert_eq!(outcome(&window), None);
    window.take(says("done"));
    // Another one, from the thread panel, says nothing here.
    window.take(says("done again"));
    assert_eq!(outcome(&window).as_deref(), Some("done"));
    window.take(close(Layer::Usage));
    window.take(open(Layer::Usage));
    assert_eq!(window.state.usage_reset(), None);
}
