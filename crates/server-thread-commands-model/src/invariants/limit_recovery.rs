//! Invariants for `threads::limit_recovery`: only a live usage-limit failure with a window after
//! its run gets a command; an unarmed window is armed only within a day of its reset and only
//! when a setting asks, and an armed one never again; an armed window resumes only once it reset,
//! auto-resume is on and no snooze runs, whatever the settings say now; a command's id names the
//! window and never the time it was decided; which events make the sweep look again; an idle
//! hint never outlives a change or its age, and a wake time read before a change is never kept;
//! and an arm writes nothing over the same window and never resumes a run Stop reached.

use serde_json::{Value, json};
use tern_server_projection_model::limit_recovery::{Candidate, LimitRecovery};
use tern_server_wire::time::{iso, parse_millis};

use super::{CASES, Draw};
use crate::threads::decide::LimitRecoveryUpdate;
use crate::threads::limit_recovery::{
    DUE_HINT_MAX_AGE_MS, DueHintState, MAX_OVERDUE_ARM_MS, RESUME_TEXT, RecoveryAction, Toggles,
    affects_limit_recovery, already_armed, arm_update, limit_recovery_command,
};

const HOUR: i64 = 60 * 60 * 1000;
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const RUNS: &[&str] = &["r1", "r2"];

/// A time within `hours` hours either side of now.
fn around(draw: &mut Draw, hours: i64) -> i64 {
    NOW - hours * HOUR + (draw.next() % (2 * hours * HOUR) as u64) as i64
}

/// A recovery the thread may have armed: for the window the candidate reports, or another.
fn recovery(draw: &mut Draw, run_id: &str, reset_at: Option<&str>) -> LimitRecovery {
    let same = draw.below(3) != 0;
    LimitRecovery {
        request_id: draw
            .pick(&[None, Some("limit-arm:x"), Some("req")])
            .map(str::to_owned),
        run_id: if same || draw.below(2) == 0 {
            run_id.to_owned()
        } else {
            "r0".to_owned()
        },
        reset_at: match reset_at {
            Some(reset_at) if same => reset_at.to_owned(),
            _ => iso(around(draw, 30)),
        },
        auto_resume: draw.below(2) == 0,
        snooze: *draw.pick(&[None, Some(true), Some(false)]),
    }
}

/// A thread the candidates query could return, and some it filters out before this decides.
fn candidate(draw: &mut Draw) -> Candidate {
    let latest_run_id = if draw.below(12) == 0 {
        String::new()
    } else {
        (*draw.pick(RUNS)).to_owned()
    };
    let completed = around(draw, 30);
    let usage_limit_reset_at = match draw.below(10) {
        0 => None,
        1 => Some("soon".to_owned()),
        // A window that reset before the run ended.
        2 => Some(iso(completed - draw.below(HOUR as usize) as i64)),
        _ => Some(iso(completed + 1 + draw.below(6 * HOUR as usize) as i64)),
    };
    let limit_recovery = (draw.below(2) == 0)
        .then(|| recovery(draw, &latest_run_id, usage_limit_reset_at.as_deref()));
    Candidate {
        id: (*draw.pick(&["t1", "t2"])).to_owned(),
        last_error_class: (*draw.pick(&["usage_limit", "usage_limit", "usage_limit", "auth"]))
            .to_owned(),
        usage_limit_reset_at,
        latest_run_completed_at: (draw.below(5) != 0).then(|| iso(completed)),
        updated_at: if draw.below(10) == 0 {
            "yesterday".to_owned()
        } else {
            iso(completed)
        },
        latest_run_id,
        archived_at: (draw.below(10) == 0).then(|| iso(around(draw, 30))),
        settled_override: draw
            .pick(&[None, None, None, Some("settled"), Some("unsettled")])
            .map(str::to_owned),
        limit_recovery,
        snoozed_until: (draw.below(3) == 0).then(|| iso(around(draw, 30))),
    }
}

fn reset_ms(candidate: &Candidate) -> Option<i64> {
    candidate
        .usage_limit_reset_at
        .as_deref()
        .and_then(parse_millis)
}

/// When the run the window follows ended, as the command reads it.
fn baseline_ms(candidate: &Candidate) -> Option<i64> {
    candidate
        .latest_run_completed_at
        .as_deref()
        .and_then(parse_millis)
        .or_else(|| parse_millis(&candidate.updated_at))
}

/// Whether the thread already armed the window the candidate reports.
fn armed(candidate: &Candidate) -> Option<&LimitRecovery> {
    candidate.limit_recovery.as_ref().filter(|recovery| {
        recovery.run_id == candidate.latest_run_id
            && Some(recovery.reset_at.as_str()) == candidate.usage_limit_reset_at.as_deref()
    })
}

fn identity(candidate: &Candidate) -> String {
    format!(
        "{}:{}:{}",
        candidate.id,
        candidate.latest_run_id,
        reset_ms(candidate).unwrap_or_default()
    )
}

fn decide(draw: &mut Draw) -> (Candidate, bool, bool, i64, Option<RecoveryAction>) {
    let candidate = candidate(draw);
    let auto_resume = draw.below(2) == 0;
    let snooze = draw.below(2) == 0;
    let now = around(draw, 36);
    let action = limit_recovery_command(&candidate, auto_resume, now, snooze);
    (candidate, auto_resume, snooze, now, action)
}

#[test]
fn invariant_only_a_live_usage_limit_with_a_window_after_its_run_gets_a_command() {
    let mut draw = Draw::new(0x5EED_1501);
    for _ in 0..CASES * 4 {
        let (candidate, _, _, _, action) = decide(&mut draw);
        let live = candidate.last_error_class == "usage_limit"
            && !candidate.latest_run_id.is_empty()
            && candidate.archived_at.is_none()
            && candidate.settled_override.as_deref() != Some("settled");
        let window_after_run = reset_ms(&candidate)
            .zip(baseline_ms(&candidate))
            .is_some_and(|(reset, baseline)| reset > baseline);
        if !(live && window_after_run) {
            assert_eq!(action, None, "{candidate:?}");
        }
        let thread_id = match &action {
            None => continue,
            Some(RecoveryAction::AutoArm { thread_id, .. }) => thread_id.as_str(),
            Some(RecoveryAction::Resume { command }) => command["threadId"].as_str().unwrap(),
        };
        assert_eq!(thread_id, candidate.id, "{candidate:?}");
    }
}

#[test]
fn invariant_an_unarmed_window_is_armed_within_a_day_of_its_reset_when_a_setting_asks() {
    let mut draw = Draw::new(0x5EED_1502);
    for _ in 0..CASES * 4 {
        let (candidate, auto_resume, snooze, now, action) = decide(&mut draw);
        let arm = match &action {
            Some(RecoveryAction::AutoArm {
                command_id,
                thread_id,
                limit_recovery,
            }) => Some((command_id, thread_id, limit_recovery)),
            _ => None,
        };
        // An armed window is never armed again, so arming cannot loop.
        if armed(&candidate).is_some() {
            assert!(arm.is_none(), "{candidate:?}");
            continue;
        }
        let Some((reset, baseline)) = reset_ms(&candidate).zip(baseline_ms(&candidate)) else {
            continue;
        };
        let live = candidate.last_error_class == "usage_limit"
            && !candidate.latest_run_id.is_empty()
            && candidate.archived_at.is_none()
            && candidate.settled_override.as_deref() != Some("settled");
        let expected = live
            && reset > baseline
            && now - reset <= MAX_OVERDUE_ARM_MS
            && (auto_resume || (snooze && reset > now));
        assert_eq!(arm.is_some(), expected, "{candidate:?} at {now}");
        // Nothing but an arm comes of an unarmed window.
        assert!(
            matches!(action, None | Some(RecoveryAction::AutoArm { .. })),
            "{candidate:?}"
        );
        let Some((command_id, thread_id, update)) = arm else {
            continue;
        };
        assert_eq!(command_id, &format!("limit-arm:{}", identity(&candidate)));
        assert_eq!(thread_id, &candidate.id);
        assert_eq!(update.run_id, candidate.latest_run_id);
        assert_eq!(
            Some(update.reset_at.as_str()),
            candidate.usage_limit_reset_at.as_deref()
        );
        assert_eq!(update.auto_resume, Some(auto_resume));
        // A snooze is armed only for a window still to come.
        assert_eq!(update.snooze, Some(snooze && reset > now), "{candidate:?}");
    }
}

#[test]
fn invariant_an_armed_window_resumes_once_it_reset_and_no_snooze_runs_whatever_the_settings() {
    let mut draw = Draw::new(0x5EED_1503);
    for _ in 0..CASES * 4 {
        let (candidate, auto_resume, snooze, now, action) = decide(&mut draw);
        let Some(recovery) = armed(&candidate) else {
            assert!(
                !matches!(action, Some(RecoveryAction::Resume { .. })),
                "{candidate:?}"
            );
            continue;
        };
        // The settings decide arming only: an armed window resumes as it was armed.
        for (other_resume, other_snooze) in [(true, true), (false, false), (true, false)] {
            assert_eq!(
                limit_recovery_command(&candidate, other_resume, now, other_snooze),
                action,
                "{candidate:?} with {auto_resume} {snooze}"
            );
        }
        let Some(action) = action else {
            continue;
        };
        let RecoveryAction::Resume { command } = action else {
            panic!("an armed window is never armed again: {candidate:?}");
        };
        let reset = reset_ms(&candidate).unwrap();
        assert!(recovery.auto_resume && reset <= now, "{candidate:?}");
        assert!(
            candidate
                .snoozed_until
                .as_deref()
                .and_then(parse_millis)
                .is_none_or(|until| until <= now),
            "{candidate:?}"
        );
        let request = recovery.request_id.as_deref().unwrap_or("legacy");
        let id = format!("limit-resume:{}:{request}", identity(&candidate));
        assert_eq!(command["type"], "message.dispatch");
        assert_eq!(command["commandId"], json!(id));
        assert_eq!(command["messageId"], json!(id));
        assert_eq!(command["text"], RESUME_TEXT);
        assert_eq!(
            command["usageLimitContinuationOfRunId"],
            json!(candidate.latest_run_id)
        );
        assert_eq!(
            command.get("usageLimitRecoveryRequestId"),
            recovery.request_id.as_ref().map(|id| json!(id)).as_ref()
        );
        assert_eq!(command["dispatchMode"]["type"], "start_immediately");
    }
}

#[test]
fn invariant_a_command_names_its_window_and_not_the_time_it_was_decided() {
    let mut draw = Draw::new(0x5EED_1504);
    for _ in 0..CASES * 2 {
        let candidate = candidate(&mut draw);
        let auto_resume = draw.below(2) == 0;
        let snooze = draw.below(2) == 0;
        let ids: Vec<String> = (0..6)
            .filter_map(|_| {
                let now = around(&mut draw, 36);
                match limit_recovery_command(&candidate, auto_resume, now, snooze)? {
                    RecoveryAction::AutoArm { command_id, .. } => Some(command_id),
                    RecoveryAction::Resume { command } => {
                        Some(command["commandId"].as_str().unwrap().to_owned())
                    }
                }
            })
            .collect();
        // A sweep that runs again before the arm or resume lands sends the same command, which
        // the command receipts then take once.
        assert!(ids.windows(2).all(|pair| pair[0] == pair[1]), "{ids:?}");
    }
}

#[test]
fn invariant_an_arm_once_written_leads_to_a_resume_or_to_nothing() {
    let mut draw = Draw::new(0x5EED_1505);
    for _ in 0..CASES * 4 {
        let (mut candidate, _, _, now, action) = decide(&mut draw);
        let Some(RecoveryAction::AutoArm {
            command_id,
            limit_recovery,
            ..
        }) = action
        else {
            continue;
        };
        let stopped = draw.below(3) == 0;
        let written = arm_update(limit_recovery, stopped);
        candidate.limit_recovery = Some(LimitRecovery {
            request_id: Some(command_id),
            run_id: written.run_id.clone(),
            reset_at: written.reset_at.clone(),
            auto_resume: written.auto_resume.unwrap_or(false),
            snooze: written.snooze,
        });
        for later in [now, now + HOUR, now + 2 * MAX_OVERDUE_ARM_MS] {
            for (auto_resume, snooze) in [(true, true), (false, true), (true, false)] {
                let next = limit_recovery_command(&candidate, auto_resume, later, snooze);
                match next {
                    None => {}
                    Some(RecoveryAction::Resume { .. }) => {
                        assert!(!stopped && written.auto_resume == Some(true));
                    }
                    Some(RecoveryAction::AutoArm { .. }) => {
                        panic!("a written arm is armed again: {candidate:?}")
                    }
                }
            }
        }
    }
}

#[test]
fn invariant_only_thread_run_request_session_and_error_item_events_wake_the_sweep() {
    const TYPES: &[&str] = &[
        "thread.created",
        "thread.metadata-updated",
        "thread.",
        "run.created",
        "run.updated",
        "run.deleted",
        "runtime-request.updated",
        "runtime-request.created",
        "provider-session.updated",
        "provider-session.",
        "turn-item.updated",
        "turn-item.created",
        "message.updated",
        "project.created",
        "",
        "threads.updated",
    ];
    let mut draw = Draw::new(0x5EED_1506);
    for _ in 0..CASES {
        let event_type = *draw.pick(TYPES);
        let payload = draw
            .pick(&[
                json!({}),
                json!({ "type": "error" }),
                json!({ "type": "assistant_message" }),
                json!({ "type": 1 }),
                Value::Null,
            ])
            .clone();
        let expected = event_type.starts_with("thread.")
            || event_type.starts_with("provider-session.")
            || matches!(
                event_type,
                "run.created" | "run.updated" | "runtime-request.updated"
            )
            || (event_type == "turn-item.updated" && payload["type"] == "error");
        assert_eq!(
            affects_limit_recovery(event_type, &payload),
            expected,
            "{event_type} {payload}"
        );
    }
}

#[test]
fn invariant_an_idle_hint_never_outlives_a_change_or_its_age() {
    let mut draw = Draw::new(0x5EED_1507);
    for _ in 0..CASES {
        let mut due = DueHintState::default();
        // The wake time and when it was read, as the reference keeps them.
        let mut kept: Option<(Option<i64>, i64)> = None;
        let mut now = NOW;
        let mut versions = vec![due.version()];
        let mut steps = Vec::new();
        for _ in 0..draw.below(16) {
            now += *draw.pick(&[0, 1, 1_000, 60_000, DUE_HINT_MAX_AGE_MS, HOUR]);
            match draw.below(3) {
                0 => {
                    due.invalidate();
                    kept = None;
                    versions.push(due.version());
                    steps.push(format!("invalidate at {now}"));
                }
                1 => {
                    // A sweep that read its version some changes ago records what it read.
                    let read = *draw.pick(&versions);
                    let wake = *draw.pick(&[None, Some(now), Some(now + 1), Some(now + HOUR)]);
                    due.record(read, wake, now);
                    if read == due.version() {
                        kept = Some((wake, now));
                    }
                    steps.push(format!("record {wake:?} read at {read} at {now}"));
                }
                _ => {}
            }
            let later = now + *draw.pick(&[0, 1, 30_000, DUE_HINT_MAX_AGE_MS - 1, HOUR]);
            let expected = kept.is_some_and(|(wake, checked)| {
                wake.is_none_or(|wake| wake > later) && later - checked < DUE_HINT_MAX_AGE_MS
            });
            assert_eq!(due.is_idle(later), expected, "{steps:?} then {later}");
        }
    }
}

#[test]
fn invariant_an_arm_writes_nothing_over_its_window_and_no_resume_after_stop() {
    let mut draw = Draw::new(0x5EED_1508);
    for _ in 0..CASES * 2 {
        let reset_at = iso(around(&mut draw, 30));
        let update = LimitRecoveryUpdate {
            run_id: (*draw.pick(RUNS)).to_owned(),
            reset_at: reset_at.clone(),
            auto_resume: *draw.pick(&[None, Some(true), Some(false)]),
            snooze: *draw.pick(&[None, Some(true), Some(false)]),
        };
        let stored = match draw.below(6) {
            0 => None,
            1 => Some(Value::Null),
            2 => Some(json!({ "runId": update.run_id, "resetAt": reset_at })),
            3 => Some(json!({ "runId": "  ", "resetAt": reset_at, "autoResume": true })),
            _ => Some(json!({
                "runId": *draw.pick(RUNS),
                "resetAt": *draw.pick(&[reset_at.as_str(), "2026-12-02T08:00:00Z"]),
                "autoResume": draw.below(2) == 0,
                "requestId": *draw.pick(&[Value::Null, json!("req")]),
            })),
        };
        let parsed = stored.as_ref().and_then(LimitRecovery::parse);
        assert_eq!(
            already_armed(stored.as_ref(), &update),
            parsed
                .is_some_and(|existing| existing.run_id == update.run_id
                    && existing.reset_at == update.reset_at),
            "{stored:?} {update:?}"
        );

        let stopped = draw.below(2) == 0;
        let written = arm_update(update.clone(), stopped);
        assert_eq!(
            (&written.run_id, &written.reset_at),
            (&update.run_id, &update.reset_at)
        );
        if stopped {
            assert_eq!(
                (written.auto_resume, written.snooze),
                (Some(false), Some(false))
            );
        } else {
            assert_eq!(written, update);
        }
    }
}

#[test]
fn invariant_a_limit_setting_is_on_only_when_set_to_true() {
    const VALUES: &[Option<Value>] = &[
        None,
        Some(Value::Null),
        Some(Value::Bool(true)),
        Some(Value::Bool(false)),
        Some(Value::String(String::new())),
    ];
    let mut draw = Draw::new(0x5EED_1509);
    for _ in 0..CASES {
        let mut settings = json!({});
        let mut expected = [false; 2];
        for (index, key) in ["autoResumeLimitedThreads", "snoozeLimitedThreads"]
            .into_iter()
            .enumerate()
        {
            let value = match draw.below(4) {
                0 => Some(json!("true")),
                1 => Some(json!(1)),
                _ => draw.pick(VALUES).clone(),
            };
            if let Some(value) = value {
                expected[index] = value == json!(true);
                settings[key] = value;
            }
        }
        // Settings that are not an object turn nothing on.
        if draw.below(10) == 0 {
            settings = json!([true, true]);
            expected = [false; 2];
        }
        let toggles = Toggles::of(&settings);
        assert_eq!(
            [toggles.auto_resume, toggles.snooze],
            expected,
            "{settings}"
        );
    }
}
