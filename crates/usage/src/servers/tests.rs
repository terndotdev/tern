use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_protocol::usage::{CONTRACT_VERSION, UsageSummaryInput};

use super::*;
use crate::period::{Period, window};
use crate::testing::{Fake, summary};

fn listed(key: &str, link: Link) -> Listed {
    Listed {
        key: key.into(),
        label: key.to_uppercase(),
        link,
    }
}

fn input() -> UsageSummaryInput {
    let now: Timestamp = "2026-12-12T03:00:00Z".parse().unwrap();
    window(Period::Week, now, &TimeZone::UTC, "UTC")
}

/// A server's fake answer, its folders on a host of its own.
fn answer(host: &str) -> Answer {
    let input = input();
    let mut summary = summary(&input, Fake::Data);
    for source in &mut summary.sources {
        source.fingerprint.host_id = host.into();
    }
    Answer { input, summary }
}

fn tokens(fleet: &Fleet) -> u64 {
    fleet
        .shown()
        .unwrap()
        .summary
        .buckets
        .iter()
        .map(|bucket| bucket.totals.total())
        .sum()
}

fn fleet(keys: &[&str]) -> Fleet {
    let mut fleet = Fleet::default();
    fleet.set_listed(
        keys.iter()
            .map(|key| listed(key, Link::Connected))
            .collect(),
    );
    fleet
}

#[test]
fn one_server_failing_keeps_the_others_answer_and_names_it() {
    let mut fleet = fleet(&["mac", "vps"]);
    let mac = fleet.start("mac");
    let vps = fleet.start("vps");
    assert_eq!(fleet.body(false), Body::Loading);

    assert!(fleet.finish("mac", mac, Ok(answer("mac"))));
    assert_eq!(fleet.body(true), Body::Overview);
    // The VPS has not answered, so the totals are partial meanwhile.
    assert!(fleet.partial());
    let one = tokens(&fleet);

    fleet.finish("vps", vps, Err(Problem::Failed("disk".into())));
    assert!(!fleet.partial());
    assert_eq!(tokens(&fleet), one);
    assert_eq!(fleet.body(true), Body::Overview);
    let problems = fleet.problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].0.key, "vps");
    assert!(!fleet.kept("vps"));
    let servers = fleet.listed().to_vec();
    assert_eq!(fleet.status(&servers[0]), Status::Ready);
    assert_eq!(fleet.status(&servers[1]), Status::Unavailable);
}

#[test]
fn two_servers_add_up_and_a_shared_folder_counts_once() {
    let mut fleet = fleet(&["mac", "vps"]);
    let id = fleet.start("mac");
    fleet.finish("mac", id, Ok(answer("mac")));
    let one = tokens(&fleet);
    let id = fleet.start("vps");
    fleet.finish("vps", id, Ok(answer("vps")));
    assert_eq!(tokens(&fleet), one * 2);

    // The same folders read by both: counted once.
    let id = fleet.start("vps");
    fleet.finish("vps", id, Ok(answer("mac")));
    assert_eq!(tokens(&fleet), one);
    assert_eq!(fleet.coverage().unwrap().duplicates.len(), 3);
}

#[test]
fn an_old_format_is_left_out_and_asks_for_an_update() {
    let mut fleet = fleet(&["mac", "old"]);
    let id = fleet.start("mac");
    fleet.finish("mac", id, Ok(answer("mac")));
    let one = tokens(&fleet);
    let mut old = answer("old");
    old.summary.contract_version = CONTRACT_VERSION - 3;
    let id = fleet.start("old");
    fleet.finish("old", id, Ok(old));
    assert_eq!(tokens(&fleet), one);
    let servers = fleet.listed().to_vec();
    assert_eq!(fleet.status(&servers[1]), Status::UpdateRequired);
}

#[test]
fn picking_servers_sums_only_those_and_none_says_so() {
    let mut fleet = fleet(&["mac", "vps"]);
    for key in ["mac", "vps"] {
        let id = fleet.start(key);
        fleet.finish(key, id, Ok(answer(key)));
    }
    let both = tokens(&fleet);
    let servers = fleet.listed().to_vec();

    let mut selection = fleet.selection().clone();
    selection.toggle("vps", &servers);
    assert_eq!(selection.label(&servers), SelectionLabel::One("MAC".into()));
    fleet.set_selection(selection.clone());
    assert_eq!(tokens(&fleet) * 2, both);

    // Picking the one left out again picks them all.
    selection.toggle("vps", &servers);
    assert!(selection.all());

    selection.set_all(false);
    assert_eq!(selection.label(&servers), SelectionLabel::Some(0));
    fleet.set_selection(selection);
    assert!(fleet.shown().is_none());
    assert_eq!(fleet.body(false), Body::Unselected);
}

#[test]
fn statuses_follow_the_connection_and_the_read() {
    let mut fleet = Fleet::default();
    fleet.set_listed(vec![
        listed("mac", Link::Connected),
        listed("vps", Link::Connecting),
        listed("pi", Link::Refused),
    ]);
    let servers = fleet.listed().to_vec();
    assert_eq!(fleet.status(&servers[0]), Status::Scanning);
    assert_eq!(fleet.status(&servers[1]), Status::Connecting);
    assert_eq!(fleet.status(&servers[2]), Status::Unavailable);

    let id = fleet.start("mac");
    let mut first = answer("mac");
    first.summary.sources[0].refreshing = Some(true);
    fleet.finish("mac", id, Ok(first));
    assert_eq!(
        fleet.status(&servers[0]),
        Status::Updating(vec!["claude".into()])
    );
    fleet.start("mac");
    assert_eq!(fleet.status(&servers[0]), Status::Refreshing);

    let id = fleet.start("vps");
    fleet.finish("vps", id, Err(Problem::Offline));
    assert_eq!(fleet.status(&servers[1]), Status::Connecting);
}

#[test]
fn a_server_no_longer_listed_drops_out_of_the_sum() {
    let mut fleet = fleet(&["mac", "vps"]);
    for key in ["mac", "vps"] {
        let id = fleet.start(key);
        fleet.finish(key, id, Ok(answer(key)));
    }
    let both = tokens(&fleet);
    fleet.set_listed(vec![listed("mac", Link::Connected)]);
    assert_eq!(tokens(&fleet) * 2, both);
    assert!(fleet.needs_read("vps", &input()));
    assert!(!fleet.needs_read("mac", &input()));
}

#[test]
fn no_server_at_all_is_a_problem() {
    let mut fleet = Fleet::default();
    // Loading until the app's servers are taken.
    assert_eq!(fleet.body(false), Body::Loading);
    fleet.set_listed(Vec::new());
    assert_eq!(fleet.body(false), Body::Problem);
}

#[test]
fn access_requests_stay_with_the_server_that_asked() {
    let mut fleet = fleet(&["mac", "vps"]);
    let input = input();
    let id = fleet.start("vps");
    fleet.finish(
        "vps",
        id,
        Ok(Answer {
            summary: summary(&input, Fake::Access),
            input,
        }),
    );
    let requests = fleet.access_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "vps");
    // The sum carries none, so none can reach the wrong server.
    assert!(fleet.shown().unwrap().summary.access_requests.is_none());
}

#[test]
fn a_format_change_excludes_the_last_answer_until_a_compatible_read() {
    let mut fleet = fleet(&["mac", "vps"]);
    let id = fleet.start("mac");
    fleet.finish("mac", id, Ok(answer("mac")));
    let one = tokens(&fleet);
    let mut vps = answer("vps");
    vps.input.since_day = "2026-12-01".into();
    let id = fleet.start("vps");
    fleet.finish("vps", id, Ok(vps.clone()));
    assert_eq!(tokens(&fleet), one * 2);
    assert_eq!(fleet.shown().unwrap().input, vps.input);

    let id = fleet.start("vps");
    fleet.finish("vps", id, Err(Problem::Offline));
    assert!(fleet.kept("vps"));
    assert_eq!(tokens(&fleet), one * 2);

    let mut incompatible = vps.clone();
    incompatible.summary.contract_version = CONTRACT_VERSION + 1;
    let id = fleet.start("vps");
    fleet.finish("vps", id, Ok(incompatible));
    assert!(!fleet.kept("vps"));
    assert_eq!(tokens(&fleet), one);
    assert_eq!(fleet.shown().unwrap().input, input());
    assert_eq!(fleet.coverage().unwrap().contributing, ["mac"]);

    let mut only_vps = Selection::default();
    only_vps.toggle("mac", fleet.listed());
    fleet.set_selection(only_vps);
    assert!(fleet.kept("vps"));
    assert_eq!(fleet.shown().unwrap().input, vps.input);
    fleet.set_selection(Selection::default());
    let id = fleet.start("vps");
    fleet.finish("vps", id, Err(Problem::Offline));
    assert!(!fleet.kept("vps"));
    assert_eq!(tokens(&fleet), one);

    let id = fleet.start("vps");
    fleet.finish("vps", id, Ok(vps.clone()));
    assert!(fleet.kept("vps"));
    assert_eq!(tokens(&fleet), one * 2);
    assert_eq!(fleet.shown().unwrap().input, vps.input);
}

#[test]
fn two_selected_servers_with_incompatible_refreshes_have_no_sum() {
    let mut fleet = fleet(&["mac", "vps"]);
    for key in ["mac", "vps"] {
        let id = fleet.start(key);
        fleet.finish(key, id, Ok(answer(key)));
        let mut old = answer(key);
        old.summary.contract_version = CONTRACT_VERSION - 3;
        let id = fleet.start(key);
        fleet.finish(key, id, Ok(old));
        assert!(fleet.shown().is_none());
        assert!(fleet.coverage().is_none());
    }
    assert_eq!(fleet.body(false), Body::Problem);
    assert_eq!(fleet.problems().len(), 2);
    let id = fleet.start("mac");
    fleet.finish("mac", id, Ok(answer("mac")));
    assert_eq!(fleet.body(true), Body::Overview);
    assert_eq!(fleet.coverage().unwrap().contributing, ["mac"]);
}
