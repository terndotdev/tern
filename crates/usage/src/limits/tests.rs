use jiff::{SignedDuration, Timestamp};
use tern_protocol::usage_limits::{
    ExternalUsage, ResetCreditOption, ResetCredits, UsageWindow, WindowKind,
};

use super::*;

fn now() -> Timestamp {
    "2026-12-12T12:00:00Z".parse().unwrap()
}

fn in_mins(mins: i64) -> String {
    (now() + SignedDuration::from_mins(mins)).to_string()
}

fn window(
    id: &str,
    kind: WindowKind,
    used: f64,
    resets_in: Option<i64>,
    length: Option<u64>,
) -> UsageWindow {
    UsageWindow {
        id: id.into(),
        kind,
        label: id.into(),
        model_ids: None,
        provider_ids: None,
        used_percent: used,
        resets_at: resets_in.map(in_mins),
        window_duration_mins: length,
    }
}

fn session(used: f64, resets_in: i64) -> UsageWindow {
    window(
        "five_hour",
        WindowKind::Session,
        used,
        Some(resets_in),
        Some(300),
    )
}

fn account(key: &str, provider: &str, email: Option<&str>, windows: Vec<UsageWindow>) -> Account {
    Account {
        key: key.into(),
        provider: provider.into(),
        name: email.unwrap_or(key).into(),
        email: email.map(str::to_owned),
        plan: None,
        capacity: None,
        signed_in: vec!["this Mac".into()],
        redeem: None,
        cached: false,
        checked_at: Some(now()),
        windows,
        reset_credits: None,
        external_usage: None,
        message: None,
    }
}

#[test]
fn a_providers_accounts_share_one_pool_and_a_bigger_plan_weighs_more() {
    let mut max = account("a", "claude", Some("a@x.dev"), vec![session(50., 120)]);
    max.capacity = Some(5.);
    let mut pro = account("b", "claude", Some("b@x.dev"), vec![session(10., 60)]);
    pro.capacity = Some(1.);
    let pools = pools(&[max, pro], now());
    assert_eq!(pools.len(), 1);
    let window = &pools[0].windows[0];
    // (50 × 5 + 10 × 1) / 6 = 43.3
    assert_eq!((window.used_percent, window.remaining_percent), (43, 57));
    // Each reset gives back its share of the pool: 50 × 5 / 6 and 10 / 6.
    let restores: Vec<_> = window.resets.iter().map(|r| r.restores_percent).collect();
    assert_eq!(restores, vec![2, 42]);
}

#[test]
fn one_plan_tern_does_not_know_counts_every_account_once() {
    let mut max = account("a", "claude", Some("a@x.dev"), vec![session(50., 120)]);
    max.capacity = Some(5.);
    let unknown = account("b", "claude", Some("b@x.dev"), vec![session(10., 60)]);
    let window = &pools(&[max, unknown], now())[0].windows[0];
    assert_eq!(window.remaining_percent, 70);
}

#[test]
fn claudes_plans_weigh_only_in_the_session() {
    let weekly = |used| {
        window(
            "seven_day",
            WindowKind::Weekly,
            used,
            Some(3_000),
            Some(10_080),
        )
    };
    let mut max = account("a", "claude", Some("a@x.dev"), vec![weekly(50.)]);
    max.capacity = Some(5.);
    let mut pro = account("b", "claude", Some("b@x.dev"), vec![weekly(10.)]);
    pro.capacity = Some(1.);
    assert_eq!(
        pools(&[max, pro], now())[0].windows[0].remaining_percent,
        70
    );
}

#[test]
fn codex_pools_its_windows_by_kind_whatever_their_ids() {
    let a = account(
        "a",
        "codex",
        Some("a@x.dev"),
        vec![window(
            "primary",
            WindowKind::Session,
            20.,
            Some(60),
            Some(300),
        )],
    );
    let b = account(
        "b",
        "codex",
        Some("b@x.dev"),
        vec![window(
            "secondary",
            WindowKind::Session,
            40.,
            Some(90),
            Some(300),
        )],
    );
    let pools = pools(&[a, b], now());
    assert_eq!(pools[0].windows.len(), 1);
    assert_eq!(pools[0].windows[0].remaining_percent, 70);
    // Other providers keep windows with different ids apart.
    let c = account(
        "c",
        "antigravity",
        None,
        vec![window("pro", WindowKind::Other, 10., None, None)],
    );
    let d = account(
        "d",
        "antigravity",
        None,
        vec![window("flash", WindowKind::Other, 10., None, None)],
    );
    assert_eq!(super::pools(&[c, d], now())[0].windows.len(), 2);
}

#[test]
fn a_spent_week_holds_the_session_until_the_week_resets() {
    let spent = account(
        "a",
        "claude",
        Some("a@x.dev"),
        vec![
            session(20., 60),
            window(
                "seven_day",
                WindowKind::Weekly,
                100.,
                Some(600),
                Some(10_080),
            ),
        ],
    );
    let pools = pools(&[spent], now());
    let session = &pools[0].windows[0];
    assert_eq!(session.kind, WindowKind::Session);
    assert_eq!(session.remaining_percent, 0);
    let member = &session.members[0];
    assert_eq!(member.window.resets_at, Some(in_mins(600)));
    assert_eq!(member.refill_percent, 100.);
    // Being held back has no pace.
    assert_eq!(session.pace, None);
}

#[test]
fn accounts_line_up_by_when_their_shortest_window_resets() {
    let later = account("a", "claude", Some("a@x.dev"), vec![session(0., 200)]);
    let sooner = account("b", "claude", Some("b@x.dev"), vec![session(0., 30)]);
    let never = account(
        "c",
        "claude",
        Some("c@x.dev"),
        vec![window("five_hour", WindowKind::Session, 0., None, None)],
    );
    let pool = &pools(&[never, later, sooner], now())[0];
    let keys: Vec<_> = pool.accounts.iter().map(|a| a.key.as_str()).collect();
    assert_eq!(keys, ["b", "a", "c"]);
    // An account without a window gets an empty column.
    let weekly = account(
        "d",
        "claude",
        Some("d@x.dev"),
        vec![window("seven_day", WindowKind::Weekly, 0., None, None)],
    );
    let pool = &super::pools(&[pool.accounts[0].clone(), weekly], now())[0];
    assert_eq!(pool.windows[0].columns, vec![Some(0), None]);
}

#[test]
fn a_pools_pace_counts_only_the_accounts_whose_windows_have_one() {
    // 300 minutes long, 150 left: half the time is gone.
    let timed = account("a", "codex", None, vec![session(80., 150)]);
    let ahead = pools(std::slice::from_ref(&timed), now());
    assert_eq!(ahead[0].windows[0].pace, Some(Standing::Ahead(30)));
    assert_eq!(ahead[0].windows[0].pace_remaining_percent, Some(50));
    // An account without a length spends without a clock, so it leaves
    // the pool's pace alone.
    let untimed = account(
        "b",
        "codex",
        None,
        vec![window(
            "five_hour",
            WindowKind::Session,
            0.,
            Some(150),
            None,
        )],
    );
    let mixed = pools(&[timed, untimed], now());
    assert_eq!(mixed[0].windows[0].pace, Some(Standing::Ahead(30)));
    // Without a length there is no clock to judge by.
    let untimed = account(
        "a",
        "codex",
        None,
        vec![window("x", WindowKind::Session, 10., Some(150), None)],
    );
    assert_eq!(pools(&[untimed], now())[0].windows[0].pace, None);
}

#[test]
fn accounts_without_windows_and_providers_are_ordered_as_the_page_lists_them() {
    let claude = account("a", "claude", None, vec![session(0., 60)]);
    let codex = account("b", "codex", None, vec![session(0., 60)]);
    let empty = account("c", "antigravity", None, vec![]);
    let providers: Vec<_> = pools(&[claude, empty, codex], now())
        .into_iter()
        .map(|pool| pool.provider)
        .collect();
    assert_eq!(providers, ["codex", "claude"]);
}

#[test]
fn one_account_signed_in_twice_is_counted_once_with_the_fresher_reading() {
    let mut old = account("saved", "claude", Some("Me@X.dev"), vec![session(90., 60)]);
    old.checked_at = Some(now() - SignedDuration::from_hours(2));
    old.cached = true;
    old.plan = Some("Claude Max".into());
    old.capacity = Some(5.);
    let mut fresh = account(
        "instance",
        "claude",
        Some("me@x.dev"),
        vec![session(30., 60)],
    );
    fresh.signed_in = vec!["studio".into()];
    fresh.redeem = Some("claudeAgent".into());
    fresh.reset_credits = Some(ResetCredits {
        available_count: 1,
        next_expires_at: None,
        options: None,
    });
    let other = account("other", "codex", Some("me@x.dev"), vec![session(0., 60)]);
    let merged = merge(vec![old, fresh, other]);
    assert_eq!(merged.len(), 2);
    let me = &merged[0];
    assert_eq!(me.key, "saved");
    assert_eq!(me.windows[0].used_percent, 30.);
    assert!(!me.cached);
    assert_eq!(me.plan.as_deref(), Some("Claude Max"));
    assert_eq!(me.signed_in, ["this Mac", "studio"]);
    assert_eq!(me.redeem.as_deref(), Some("claudeAgent"));
    assert_eq!(me.credits(), 1);
}

#[test]
fn accounts_without_an_email_are_never_merged() {
    let a = account("a", "codex", None, vec![session(10., 60)]);
    let b = account("b", "codex", None, vec![session(20., 60)]);
    assert_eq!(merge(vec![a, b]).len(), 2);
}

#[test]
fn resets_are_offered_one_per_kind_when_the_provider_has_several() {
    let expires = in_mins(90);
    let single = ResetCredits {
        available_count: 2,
        next_expires_at: Some(expires.clone()),
        options: None,
    };
    assert_eq!(
        choices(&single),
        vec![Choice {
            credit_id: None,
            label: None,
            description: None,
            available: 2,
            expires_at: expires.parse().ok(),
        }]
    );
    let several = ResetCredits {
        available_count: 1,
        next_expires_at: None,
        options: Some(vec![ResetCreditOption {
            credit_id: "weekly".into(),
            label: "Weekly".into(),
            description: "Empties the week.".into(),
            available_count: 1,
            expires_at: None,
        }]),
    };
    let offered = choices(&several);
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].credit_id.as_deref(), Some("weekly"));
}

#[test]
fn countdowns_say_now_momentarily_or_how_long() {
    let at = |mins| window("w", WindowKind::Session, 0., Some(mins), None);
    assert_eq!(countdown(&at(-1), now()), Some(Countdown::Now));
    assert_eq!(countdown(&at(0), now()), Some(Countdown::Now));
    assert_eq!(
        countdown(&at(5), now()),
        Some(Countdown::In { millis: 300_000 })
    );
    let soon = UsageWindow {
        resets_at: Some((now() + SignedDuration::from_secs(30)).to_string()),
        ..at(0)
    };
    assert_eq!(countdown(&soon, now()), Some(Countdown::Momentarily));
}

#[test]
fn a_usage_page_is_offered_once_with_every_account_it_is_for() {
    let page = || ExternalUsage {
        label: "ChatGPT".into(),
        url: CHATGPT_USAGE_URL.into(),
    };
    let mut a = account("a", "codex", Some("a@x.dev"), vec![]);
    a.external_usage = Some(page());
    let mut b = account("b", "codex", Some("b@x.dev"), vec![]);
    b.external_usage = Some(page());
    b.message = Some("Workspace plans show usage in ChatGPT.".into());
    let none = account("c", "claude", Some("c@x.dev"), vec![session(0., 60)]);
    let links = links(&[a.clone(), b, a, none]);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].accounts, ["a@x.dev", "b@x.dev"]);
    assert_eq!(
        links[0].message.as_deref(),
        Some("Workspace plans show usage in ChatGPT.")
    );
}
