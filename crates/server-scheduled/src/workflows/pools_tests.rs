//! Steps waiting in line for a place: who goes first, who holds none, and what a restart keeps.

use super::parallel_tests::{done, gated, until_step};
use super::*;
use crate::workflows::plan::{Ask, Choice};
use crate::workflows::questions::Person;

fn end() -> Transition {
    Transition::To(Target::End(End::new(Ending::Completed)))
}

/// One agent step.
fn solo(_: &Value) -> Result<Plan, String> {
    let work = PlanStep::new("work", StepKind::Agent, "work");
    Ok(Plan::new(Target::step("work"), vec![work]))
}

/// One agent step that has the pool `builds` to itself.
fn locked(_: &Value) -> Result<Plan, String> {
    let build = PlanStep::new("build", StepKind::Agent, "build").pool("builds", 1);
    Ok(Plan::new(Target::step("build"), vec![build]))
}

/// Two agent steps side by side, in a template that lets one work at once.
fn narrow(_: &Value) -> Result<Plan, String> {
    let branch = |id: &str| {
        PlanStep::new(id, StepKind::Agent, "work").then(Transition::To(Target::step("join")))
    };
    Ok(Plan::new(
        Target::fork(&["left", "right"], "join"),
        vec![
            branch("left"),
            branch("right"),
            PlanStep::new("join", StepKind::Step, "join").then(end()),
        ],
    )
    .agent_limit(1))
}

/// An agent works while a person is asked, and the answer is noted without waiting for the agent.
fn beside(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(
        Target::fork(&["work", "decide"], "join"),
        vec![
            PlanStep::new("work", StepKind::Agent, "work")
                .then(Transition::To(Target::step("join"))),
            PlanStep::ask(
                "decide",
                Ask::new(Source::Value(json!("Go on?")), vec![Choice::new("yes")]),
            )
            .then(Transition::choices(
                vec![("yes", Target::step("note"))],
                Target::step("join"),
            )),
            PlanStep::new("note", StepKind::Step, "note")
                .then(Transition::To(Target::step("join"))),
            PlanStep::new("join", StepKind::Step, "join").then(end()),
        ],
    ))
}

pub(super) fn templates() -> Vec<Template> {
    let template =
        |workflow, plan: fn(&Value) -> Result<Plan, String>| Template::new(workflow, 1, &[], plan);
    vec![
        template("solo", solo),
        template("locked", locked),
        template("narrow", narrow),
        template("beside", beside),
    ]
}

/// Starts a run and waits until its `step` works or stands in line.
async fn start(engine: &Arc<Engine>, workflow: &str, key: &str, step: &str) -> String {
    let run = NewRun {
        workflow: workflow.to_owned(),
        ..new_run(key, "why")
    };
    let id = engine.start(run).await.unwrap().0.summary.id;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !statuses(engine, &id)
            .iter()
            .any(|(name, _, _)| name == step)
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    id
}

/// Waits until agents were asked for `count` attempts at `step`. A step runs before its agent is
/// asked, so without this two that start together can take each other's gate, or end before they
/// were at work together.
async fn until_called(fake: &Fake, step: &str, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fake.called(step) < count {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}

/// Where the run's step stands in line, once it does.
async fn line(engine: &Engine, run: &str, step: &str) -> (String, u32) {
    until_step(engine, run, step, StepStatus::Queued).await;
    let steps = engine.store.steps(run).unwrap();
    let step = steps
        .into_iter()
        .find(|record| record.name == step)
        .unwrap();
    let queue = step.queue.expect("a queued step stands in line");
    (queue.pool, queue.ahead)
}

fn agents(ahead: u32) -> (String, u32) {
    ("@agents".to_owned(), ahead)
}

#[test]
fn every_step_asks_for_its_pools_in_one_order_and_the_servers_last() {
    let names = |step: &PlanStep| {
        let pools = pools::of(step, "solo", Some(1), 2);
        pools.into_iter().map(|pool| pool.name).collect::<Vec<_>>()
    };
    let agent = PlanStep::new("s", StepKind::Agent, "work");
    let both = agent.pool("tests", 1).pool("builds", 1);
    assert_eq!(names(&both), ["builds", "tests", "@agents:solo", "@agents"]);
    // Only agents take the places for agents.
    let own = PlanStep::new("s", StepKind::Step, "work").pool("tests", 1);
    assert_eq!(names(&own), ["tests"]);
}

#[test]
fn the_smallest_limit_inside_applies_and_the_first_in_line_holds_back_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkflowStore::new(Arc::new(Database::open(dir.path()).unwrap()));
    let runs = ["shared", "lock", "after"]
        .map(|key| store.start(&new_run(key, "why")).unwrap().0.summary.id);
    let begin = |run: &str, pools: &[&Pool]| {
        let pools: Vec<Pool> = pools.iter().map(|&pool| pool.clone()).collect();
        store
            .step_begun(run, "s", StepKind::Step, &pools, false)
            .unwrap()
            .begun
    };
    let complete = |run: &str| {
        store
            .step_completed(run, "s", 1, &json!(null), None)
            .unwrap();
        let given = store.places_given(&[]).unwrap();
        given.into_iter().map(|(run, _)| run).collect::<Vec<_>>()
    };
    let (shared, lock) = (Pool::new("builds", 3), Pool::new("builds", 1));
    assert_eq!(begin(&runs[0], &[&shared]), Begun::Started(Some(1)));
    // It wants the pool to itself, and the one behind it does not slip in though there is room.
    assert_eq!(begin(&runs[1], &[&lock]), Begun::Queued);
    assert_eq!(begin(&runs[2], &[&shared]), Begun::Queued);
    assert_eq!(complete(&runs[0]), [runs[1].as_str()]);
    assert_eq!(begin(&runs[1], &[&lock]), Begun::Started(Some(1)));
    assert_eq!(begin(&runs[2], &[&shared]), Begun::Queued);

    // A step that takes another pool since asks for them in the order every step does.
    let first = Pool::new("a", 1);
    assert_eq!(begin(&runs[2], &[&first, &shared]), Begun::Queued);
    let queue = store.steps(&runs[2]).unwrap().remove(0).queue;
    assert_eq!(queue.map(|queue| queue.pool), Some("builds".to_owned()));
    let order: Vec<(String, String)> = store
        .snapshot(|tx| {
            tx.prepare(
                "SELECT pool, state FROM workflow_pool_places WHERE run_id = ?1 ORDER BY seq",
            )?
            .query_map([&runs[2]], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()
        })
        .unwrap();
    assert_eq!(
        order,
        [("a", "held"), ("builds", "queued")].map(|(pool, state)| (pool.into(), state.into()))
    );
    assert_eq!(complete(&runs[1]), [runs[2].as_str()]);
}

#[test]
fn agent_steps_go_in_the_order_they_asked_within_the_limit() {
    for limit in [1, 2] {
        let dir = tempfile::tempdir().unwrap();
        let (fake, clock) = (Fake::new(), TestClock::new());
        limited_life(dir.path(), &[1], &fake, &clock, limit, async |engine| {
            let gates: Vec<_> = (0..4)
                .map(|_| gated(&fake, "work", done(json!("done"))))
                .collect();
            let mut runs = Vec::new();
            let working = usize::try_from(limit).unwrap();
            for key in ["a", "b", "c", "d"] {
                runs.push(start(&engine, "solo", key, "work").await);
                until_called(&fake, "work", runs.len().min(working)).await;
            }
            for run in &runs[..working] {
                until_step(&engine, run, "work", StepStatus::Running).await;
            }
            for (ahead, run) in (0..).zip(&runs[working..]) {
                assert_eq!(line(&engine, run, "work").await, agents(ahead));
                let run = summary(&engine, run).await;
                assert_eq!(
                    (run.status, run.detail.as_deref()),
                    (RunStatus::Waiting, Some("queue @agents"))
                );
            }
            for (at, gate) in gates.iter().enumerate() {
                gate.notify_one();
                until_step(&engine, &runs[at], "work", StepStatus::Completed).await;
                if let Some(next) = runs.get(at + working) {
                    until_step(&engine, next, "work", StepStatus::Running).await;
                    until_called(&fake, "work", at + working + 1).await;
                }
            }
            engine.idle().await;
            assert_eq!(fake.order("work"), runs);
            assert_eq!(fake.most_agents(), working);
        });
    }
}

#[test]
fn a_raised_limit_starts_the_steps_in_line_in_their_order_while_earlier_ones_work() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let gates: Vec<_> = (0..5)
            .map(|_| gated(&fake, "work", done(json!("done"))))
            .collect();
        let mut runs = Vec::new();
        for key in ["working", "paused", "second", "third", "last"] {
            runs.push(start(&engine, "solo", key, "work").await);
        }
        let [working, paused, second, third, last] = runs.try_into().unwrap();
        until_step(&engine, &working, "work", StepStatus::Running).await;
        assert!(engine.pause(&paused).await.unwrap());
        assert_eq!(line(&engine, &last, "work").await, agents(2));

        // Every step here asked while one agent could work, the one at work too.
        engine.set_agent_limit(3);
        for run in [&second, &third] {
            until_step(&engine, run, "work", StepStatus::Running).await;
        }
        until_called(&fake, "work", 3).await;
        assert_eq!(line(&engine, &last, "work").await, agents(0));
        // Passed over, the paused run kept its turn.
        assert!(engine.resume(&paused).await.unwrap());
        assert_eq!(line(&engine, &paused, "work").await, agents(0));
        assert_eq!(line(&engine, &last, "work").await, agents(1));
        gates.iter().for_each(|gate| gate.notify_one());
        engine.idle().await;
        for run in [&working, &paused, &second, &third, &last] {
            assert_eq!(summary(&engine, run).await.status, RunStatus::Completed);
        }
        assert_eq!(fake.most_agents(), 3);
    });
}

#[test]
fn a_lowered_limit_stops_nothing_and_starts_nothing_until_there_is_room() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 3, async |engine| {
        let gates: Vec<_> = (0..4)
            .map(|_| gated(&fake, "work", done(json!("done"))))
            .collect();
        let mut runs = Vec::new();
        for key in ["a", "b", "c", "queued"] {
            runs.push(start(&engine, "solo", key, "work").await);
            until_called(&fake, "work", runs.len().min(3)).await;
        }
        let queued = runs.pop().unwrap();
        engine.set_agent_limit(1);
        for run in &runs {
            until_step(&engine, run, "work", StepStatus::Running).await;
        }
        for (gate, run) in gates.iter().zip(&runs) {
            engine.sweep().await.unwrap();
            assert_eq!(line(&engine, &queued, "work").await, agents(0));
            gate.notify_one();
            until_step(&engine, run, "work", StepStatus::Completed).await;
        }
        until_step(&engine, &queued, "work", StepStatus::Running).await;
        gates[3].notify_one();
        engine.idle().await;
        for run in runs.iter().chain([&queued]) {
            assert_eq!(summary(&engine, run).await.status, RunStatus::Completed);
        }
    });
}

#[test]
fn a_raised_limit_leaves_the_limits_of_a_template_and_a_named_pool() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let left = gated(&fake, "left", done(json!("done")));
        let narrow = start(&engine, "narrow", "narrow", "right").await;
        until_step(&engine, &narrow, "left", StepStatus::Running).await;
        let build = gated(&fake, "build", done(json!("built")));
        let first = start(&engine, "locked", "first", "build").await;
        // Behind the other branch, which waits for its template first.
        assert_eq!(line(&engine, &first, "build").await, agents(1));
        let second = start(&engine, "locked", "second", "build").await;

        engine.set_agent_limit(20);
        until_step(&engine, &first, "build", StepStatus::Running).await;
        engine.sweep().await.unwrap();
        for (run, step, pool) in [
            (&narrow, "right", "@agents:narrow"),
            (&second, "build", "builds"),
        ] {
            assert_eq!(line(&engine, run, step).await, (pool.to_owned(), 0));
        }
        left.notify_one();
        build.notify_one();
        engine.idle().await;
        assert_eq!(fake.order("build"), [first, second]);
    });
}

#[test]
fn a_restart_with_another_limit_goes_by_it_for_the_steps_already_in_line() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("work", Script::Hang);
    let runs = limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let mut runs = Vec::new();
        for key in ["a", "b", "c"] {
            runs.push(start(&engine, "solo", key, "work").await);
        }
        assert_eq!(line(&engine, &runs[2], "work").await, agents(1));
        runs
    });

    *fake.recovery.lock().unwrap() = Some(Recovery::NotStarted);
    let gates: Vec<_> = (0..3)
        .map(|_| gated(&fake, "work", done(json!("done"))))
        .collect();
    limited_life(dir.path(), &[1], &fake, &clock, 2, async |engine| {
        for run in &runs[..2] {
            until_step(&engine, run, "work", StepStatus::Running).await;
        }
        assert_eq!(line(&engine, &runs[2], "work").await, agents(0));
        gates.iter().for_each(|gate| gate.notify_one());
        engine.idle().await;
        for run in &runs {
            assert_eq!(summary(&engine, run).await.status, RunStatus::Completed);
        }
    });
}

#[test]
fn a_cancelled_run_leaves_the_line_and_gives_its_place_to_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        fake.script("work", Script::Hang);
        let working = start(&engine, "solo", "working", "work").await;
        let queued = start(&engine, "solo", "queued", "work").await;
        let next = start(&engine, "solo", "next", "work").await;
        assert_eq!(line(&engine, &next, "work").await, agents(1));

        engine.cancel(&queued).await.unwrap();
        assert_eq!(line(&engine, &next, "work").await, agents(0));
        // It ended without an attempt.
        assert_eq!(
            statuses(&engine, &queued),
            [step_status("work", StepStatus::Failed, 0)]
        );
        engine.cancel(&working).await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &next).await.status, RunStatus::Completed);
        assert_eq!(fake.order("work"), [working, next]);
    });
}

#[test]
fn a_failed_step_gives_its_place_up_and_takes_it_again_before_later_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        fake.script("work", Script::Fail("The provider refused."));
        let failed = start(&engine, "solo", "failed", "work").await;
        engine.idle().await;
        let second = gated(&fake, "work", done(json!("done")));
        let working = start(&engine, "solo", "working", "work").await;
        until_step(&engine, &working, "work", StepStatus::Running).await;
        let later = start(&engine, "solo", "later", "work").await;
        assert_eq!(line(&engine, &later, "work").await, agents(0));

        assert!(engine.resume(&failed).await.unwrap());
        assert_eq!(line(&engine, &failed, "work").await, agents(0));
        assert_eq!(line(&engine, &later, "work").await, agents(1));
        // Paused in line, it is passed over, and its turn is kept.
        assert!(engine.pause(&failed).await.unwrap());
        assert_eq!(line(&engine, &later, "work").await, agents(0));
        assert!(engine.resume(&failed).await.unwrap());
        second.notify_one();
        engine.idle().await;
        assert_eq!(
            fake.order("work"),
            [failed.clone(), working, failed.clone(), later]
        );
        assert_eq!(
            statuses(&engine, &failed),
            [step_status("work", StepStatus::Completed, 2)]
        );
        assert_eq!(fake.most_agents(), 1);
    });
}

#[test]
fn a_restart_keeps_the_line_and_the_places_of_steps_that_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("work", Script::Hang);
    let runs = limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let mut runs = Vec::new();
        for key in ["a", "b", "c"] {
            runs.push(start(&engine, "solo", key, "work").await);
        }
        assert_eq!(line(&engine, &runs[2], "work").await, agents(1));
        // What a run that is gone left taken does not keep the others waiting for good.
        engine
            .store
            .write(|tx| {
                tx.execute(
                    "INSERT INTO workflow_pool_places (pool, size, run_id, name, state) \
                     VALUES ('@agents', 1, 'gone', 'work/@agents', 'held')",
                    [],
                )
            })
            .unwrap();
        runs
    });

    // The step that was running never started, so it goes again, still first.
    *fake.recovery.lock().unwrap() = Some(Recovery::NotStarted);
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        engine.idle().await;
        let [a, b, c] = runs.try_into().unwrap();
        assert_eq!(fake.order("work"), [a.clone(), a, b, c]);
        assert_eq!(fake.most_agents(), 1);
        let left: i64 = engine
            .store
            .snapshot(|tx| {
                tx.query_row("SELECT COUNT(*) FROM workflow_pool_places", [], |row| {
                    row.get(0)
                })
            })
            .unwrap();
        assert_eq!(left, 0);
    });
}

#[test]
fn a_run_paused_across_a_restart_takes_its_place_back_before_it_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    fake.script("work", Script::Hang);
    let (paused, next) = limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let paused = start(&engine, "solo", "paused", "work").await;
        until_step(&engine, &paused, "work", StepStatus::Running).await;
        let next = start(&engine, "solo", "next", "work").await;
        assert!(engine.pause(&paused).await.unwrap());
        // Its step still works, so its place is still taken.
        engine.sweep().await.unwrap();
        assert_eq!(line(&engine, &next, "work").await, agents(0));
        (paused, next)
    });

    let gate = gated(&fake, "work", done(json!("done")));
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        // The step went with the server, so the next run has the place.
        until_step(&engine, &next, "work", StepStatus::Running).await;
        assert!(engine.resume(&paused).await.unwrap());
        let waiting = || engine.store.steps(&paused).unwrap()[0].queue.clone();
        tokio::time::timeout(Duration::from_secs(10), async {
            while waiting().is_none() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            summary(&engine, &paused).await.detail.as_deref(),
            Some("queue @agents")
        );
        assert!(fake.recovered.lock().unwrap().is_empty());
        // Only once it has its place back is the lost attempt asked about.
        *fake.recovery.lock().unwrap() = Some(Recovery::Ended(done(json!("found"))));
        gate.notify_one();
        engine.idle().await;
        for run in [&paused, &next] {
            assert_eq!(summary(&engine, run).await.status, RunStatus::Completed);
        }
        assert_eq!(*fake.recovered.lock().unwrap(), [("work".to_owned(), 1)]);
        assert_eq!(fake.order("work"), [paused, next]);
    });
}

#[test]
fn what_waits_for_a_person_holds_no_place_and_its_answer_goes_on_beside_an_agent() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let agent = gated(&fake, "work", done(json!("done")));
        let asks = start(&engine, "beside", "asks", "decide").await;
        until_step(&engine, &asks, "work", StepStatus::Running).await;
        until_step(&engine, &asks, "decide", StepStatus::Running).await;
        // The person is what the run waits for, whatever else goes on.
        assert_eq!(
            summary(&engine, &asks).await.detail.as_deref(),
            Some("question decide")
        );
        let answer = async |run: &str| {
            let question = engine.store.question(run, "decide").unwrap().unwrap();
            let who = Respondent::Person(Person {
                session_id: "session-1".to_owned(),
                label: "Desktop".to_owned(),
                may_start: true,
            });
            let yes = Answer {
                choice: "yes".to_owned(),
                reason: None,
            };
            engine
                .answer(run, "decide", &question.id, yes, who)
                .await
                .unwrap();
        };
        answer(&asks).await;
        until_step(&engine, &asks, "note", StepStatus::Completed).await;
        assert_eq!(fake.called("join"), 0);
        agent.notify_one();
        engine.idle().await;
        assert_eq!(summary(&engine, &asks).await.status, RunStatus::Completed);

        // With its agent done, a run that only waits for the person lets another one work.
        let asks = start(&engine, "beside", "waits", "decide").await;
        until_step(&engine, &asks, "work", StepStatus::Completed).await;
        let other = start(&engine, "solo", "other", "work").await;
        engine.idle().await;
        assert_eq!(summary(&engine, &other).await.status, RunStatus::Completed);
        assert_eq!(summary(&engine, &asks).await.status, RunStatus::Waiting);
        answer(&asks).await;
        engine.idle().await;
        assert_eq!(summary(&engine, &asks).await.status, RunStatus::Completed);
    });
}

#[test]
fn a_step_waiting_for_its_template_or_a_named_pool_holds_no_agent_place() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 2, async |engine| {
        // The template lets one of its two branches work; the server still has room.
        let left = gated(&fake, "left", done(json!("done")));
        let run = start(&engine, "narrow", "narrow", "right").await;
        until_step(&engine, &run, "left", StepStatus::Running).await;
        assert_eq!(
            line(&engine, &run, "right").await,
            ("@agents:narrow".to_owned(), 0)
        );
        // Working and waiting side by side, the run waits for the agent.
        assert_eq!(
            summary(&engine, &run).await.detail.as_deref(),
            Some("agent left")
        );
        let solo = start(&engine, "solo", "solo", "work").await;
        until_step(&engine, &solo, "work", StepStatus::Completed).await;
        left.notify_one();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Completed);

        // A lock lets its steps in one by one, whichever run they are of.
        let build = gated(&fake, "build", done(json!("built")));
        let first = start(&engine, "locked", "first", "build").await;
        until_step(&engine, &first, "build", StepStatus::Running).await;
        let second = start(&engine, "locked", "second", "build").await;
        assert_eq!(
            line(&engine, &second, "build").await,
            ("builds".to_owned(), 0)
        );
        let solo = start(&engine, "solo", "beside", "work").await;
        until_step(&engine, &solo, "work", StepStatus::Completed).await;
        build.notify_one();
        engine.idle().await;
        assert_eq!(fake.order("build"), [first, second]);
        assert_eq!(fake.most_agents(), 2);
    });
}
