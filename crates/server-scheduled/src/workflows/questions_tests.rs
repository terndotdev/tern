//! Questions a run puts to a person, through the engine and across restarts.

use super::*;
use crate::workflows::plan::{Ask, Choice};
use crate::workflows::questions::{Person, QuestionError};

/// Draft something, ask whether to ship it, and publish it only when a person says so.
pub(super) fn approval(_: &Value) -> Result<Plan, String> {
    Ok(Plan::new(
        Target::step("draft"),
        vec![
            PlanStep::new("draft", StepKind::Agent, "draft")
                .then(Transition::To(Target::step("decide"))),
            PlanStep::ask(
                "decide",
                Ask::new(
                    Source::Value(json!("Ship the draft?")),
                    vec![
                        Choice::new("ship").description("Publish it as it is."),
                        Choice::new("revise").require_reason(),
                    ],
                )
                .text(Source::output("draft", "/text"))
                .reference("draft"),
            )
            .after("draft")
            .then(Transition::choices(
                vec![
                    ("ship", Target::step("publish")),
                    (
                        "revise",
                        Target::End(End::new(Ending::Stopped).detail("Sent back.")),
                    ),
                ],
                Target::End(End::new(Ending::Skipped).detail("Nobody decided.")),
            )),
            PlanStep::new("publish", StepKind::Step, "publish")
                .after("decide")
                .then(Transition::To(Target::End(
                    End::new(Ending::Completed).result(Source::output("decide", "/choice")),
                ))),
        ],
    ))
}

fn approval_run(key: &str) -> NewRun {
    NewRun {
        workflow: "approval".to_owned(),
        version: 1,
        idempotency_key: key.to_owned(),
        title: String::new(),
        input: json!({}),
        subject: None,
    }
}

/// A run of the approval workflow, waiting at its question once the engine is idle.
pub(super) async fn asking(engine: &Arc<Engine>, fake: &Fake, key: &str) -> (String, String) {
    fake.script(
        "draft",
        Script::Done(json!({ "text": "Version 2 of the notes." })),
    );
    let run = engine.start(approval_run(key)).await.unwrap().0.summary.id;
    engine.idle().await;
    let question = engine
        .questions()
        .await
        .unwrap()
        .into_iter()
        .find(|question| question.run_id == run)
        .expect("the run asks its question");
    (run, question.id)
}

pub(super) fn person(may_start: bool) -> Respondent {
    Respondent::Person(Person {
        session_id: "session-1".to_owned(),
        label: "Desktop".to_owned(),
        may_start,
    })
}

pub(super) fn pick(choice: &str, reason: Option<&str>) -> Answer {
    Answer {
        choice: choice.to_owned(),
        reason: reason.map(str::to_owned),
    }
}

#[test]
fn a_question_waits_for_a_person_whose_answer_decides_the_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (run, id) = asking(&engine, &fake, "k").await;
        let waiting = summary(&engine, &run).await;
        assert_eq!(
            (waiting.status, waiting.detail.as_deref()),
            (RunStatus::Waiting, Some("question decide"))
        );
        let question = engine.store.question(&run, "decide").unwrap().unwrap();
        assert_eq!(question.title, "Ship the draft?");
        assert_eq!(question.text.as_deref(), Some("Version 2 of the notes."));
        assert_eq!(
            question
                .choices
                .iter()
                .map(|choice| (choice.value.as_str(), choice.require_reason))
                .collect::<Vec<_>>(),
            [("ship", false), ("revise", true)]
        );
        assert_eq!(question.references[0].step, "draft");
        assert_eq!(fake.called("publish"), 0);

        // Each refusal leaves the question open, the run waiting, and nothing recorded.
        let refused = [
            (pick("merge", None), person(true)),
            (pick("revise", Some("  ")), person(true)),
            (pick("ship", None), person(false)),
            (
                pick("ship", None),
                Respondent::Agent {
                    thread_id: "thread-1".to_owned(),
                },
            ),
        ];
        for (answer, who) in refused {
            let error = engine
                .answer(&run, "decide", &id, answer, who)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    QuestionError::InvalidChoice { .. }
                        | QuestionError::ReasonRequired { .. }
                        | QuestionError::NotPermitted
                        | QuestionError::AgentRefused
                ),
                "{error}"
            );
        }
        let stale = engine
            .answer(
                &run,
                "decide",
                "an earlier asking",
                pick("ship", None),
                person(true),
            )
            .await;
        assert!(matches!(stale, Err(QuestionError::Stale { .. })));
        assert_eq!(
            engine.store.question(&run, "decide").unwrap(),
            Some(question)
        );
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Waiting);

        let decided = engine
            .answer(
                &run,
                "decide",
                &id,
                pick("ship", Some(" Looks right. ")),
                person(true),
            )
            .await
            .unwrap();
        assert_eq!(decided["choice"], "ship");
        assert_eq!(decided["reason"], "Looks right.");
        assert_eq!(decided["by"]["sessionId"], "session-1");
        assert_eq!(decided["at"], "2026-12-20T09:00:00.000Z");
        engine.idle().await;
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            (run_now.status, run_now.result),
            (RunStatus::Completed, Some(json!("ship")))
        );
        assert_eq!(fake.called("publish"), 1);
        assert!(engine.questions().await.unwrap().is_empty());

        // An answer once the run has ended changes nothing, and is told what was decided.
        let late = engine
            .answer(
                &run,
                "decide",
                &id,
                pick("revise", Some("No.")),
                person(true),
            )
            .await;
        assert!(matches!(
            late,
            Err(QuestionError::Decided { decided: Some(decided), .. }) if decided["choice"] == "ship"
        ));

        // A required reason, once given, is kept with the answer; the run goes the choice's way.
        let (run, id) = asking(&engine, &fake, "revise").await;
        engine
            .answer(
                &run,
                "decide",
                &id,
                pick("revise", Some("Cite the source.")),
                person(true),
            )
            .await
            .unwrap();
        engine.idle().await;
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            (run_now.status, run_now.detail.as_deref()),
            (RunStatus::Stopped, Some("Sent back."))
        );
        assert_eq!(fake.called("publish"), 1);
    });
}

#[test]
fn a_restart_keeps_an_open_question_and_an_answer_the_run_has_not_acted_on() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let (run, id) = life(dir.path(), &[1], &fake, &clock, async |engine| {
        asking(&engine, &fake, "k").await
    });

    // The question is still the one asked, and nothing ran again to ask it.
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        let open = engine.questions().await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, id);
        assert_eq!(
            statuses(&engine, &run),
            [
                step_status("draft", StepStatus::Completed, 1),
                step_status("decide", StepStatus::Running, 1),
            ]
        );
        assert_eq!(fake.called("draft"), 1);
        // Recorded, and the server stops before the run goes on.
        engine
            .store
            .question_answered(&run, "decide", &id, &pick("ship", None), &person(true))
            .unwrap();
    });

    life(dir.path(), &[1], &fake, &clock, async |engine| {
        engine.idle().await;
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            (run_now.status, run_now.result),
            (RunStatus::Completed, Some(json!("ship")))
        );
        assert_eq!((fake.called("draft"), fake.called("publish")), (1, 1));
        assert!(engine.questions().await.unwrap().is_empty());
    });
}

#[test]
fn of_two_answers_at_once_only_one_decides_the_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (run, id) = asking(&engine, &fake, "k").await;
        let store = engine.store.clone();
        let answers: Vec<Result<Value, QuestionError>> = std::thread::scope(|scope| {
            let clients: Vec<_> = [pick("ship", None), pick("revise", Some("Not yet."))]
                .into_iter()
                .map(|answer| {
                    let (store, run, id) = (&store, &run, &id);
                    scope.spawn(move || {
                        store.question_answered(run, "decide", id, &answer, &person(true))
                    })
                })
                .collect();
            clients
                .into_iter()
                .map(|client| client.join().unwrap())
                .collect()
        });
        let winner = answers
            .iter()
            .find_map(|answer| answer.as_ref().ok())
            .expect("one answer is recorded")
            .clone();
        let loser = answers
            .into_iter()
            .find_map(Result::err)
            .expect("the other is refused");
        // The refused client is told what was decided instead.
        match loser {
            QuestionError::Decided { decided, .. } => assert_eq!(decided, Some(winner.clone())),
            other => panic!("expected the question to be decided, got {other}"),
        }

        engine.sweep().await.unwrap();
        engine.idle().await;
        let shipped = winner["choice"] == "ship";
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            run_now.status,
            if shipped {
                RunStatus::Completed
            } else {
                RunStatus::Stopped
            }
        );
        assert_eq!(fake.called("publish"), usize::from(shipped));
    });
}

#[test]
fn a_cancelled_run_cannot_go_on_and_an_unanswered_question_takes_its_own_path() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        // Cancelled from its question: it ends, and a late answer moves nothing.
        let (run, id) = asking(&engine, &fake, "cancelled").await;
        let agent = Respondent::Agent {
            thread_id: "thread-1".to_owned(),
        };
        assert!(matches!(
            engine
                .cancel_asked(&run, "decide", &id, agent.clone())
                .await,
            Err(QuestionError::AgentRefused)
        ));
        assert!(matches!(
            engine
                .cancel_asked(&run, "decide", "an earlier asking", person(true))
                .await,
            Err(QuestionError::Stale { .. })
        ));
        engine
            .cancel_asked(&run, "decide", &id, person(true))
            .await
            .unwrap();
        let late = engine
            .answer(&run, "decide", &id, pick("ship", None), person(true))
            .await;
        assert!(matches!(
            late,
            Err(QuestionError::Store(StoreError::Ended {
                status: RunStatus::Cancelled,
                ..
            }))
        ));
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Cancelled);
        assert!(engine.questions().await.unwrap().is_empty());

        // Withdrawn: the run takes the plan's path for no answer, never a choice's.
        let (run, id) = asking(&engine, &fake, "withdrawn").await;
        assert!(matches!(
            engine
                .withdraw(&run, "decide", &id, None, agent.clone())
                .await,
            Err(QuestionError::AgentRefused)
        ));
        let withdrawn = engine
            .withdraw(
                &run,
                "decide",
                &id,
                Some("Out of date.".to_owned()),
                person(true),
            )
            .await
            .unwrap();
        assert_eq!(withdrawn["outcome"], "withdrawn");
        assert_eq!(withdrawn["reason"], "Out of date.");
        assert_eq!(withdrawn.get("choice"), None);
        engine.idle().await;
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            (run_now.status, run_now.detail.as_deref()),
            (RunStatus::Skipped, Some("Nobody decided."))
        );

        // Expired, once a deadline passes: the same unanswered path.
        let (run, _) = asking(&engine, &fake, "expired").await;
        engine
            .store
            .write(|tx| {
                tx.execute(
                    "UPDATE workflow_waits SET deadline = '2026-12-20T10:00:00Z' \
                     WHERE run_id = ?1",
                    [&run],
                )
            })
            .unwrap();
        engine.sweep().await.unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Waiting);
        clock.advance(Duration::from_secs(60 * 60));
        engine.sweep().await.unwrap();
        engine.idle().await;
        let run_now = summary(&engine, &run).await;
        assert_eq!(
            (run_now.status, run_now.detail.as_deref()),
            (RunStatus::Skipped, Some("Nobody decided."))
        );
        let expired = engine.store.checkpoints(&run).unwrap();
        assert_eq!(expired[1].1.output["outcome"], "expired");

        assert_eq!(fake.called("publish"), 0);
    });
}

#[test]
fn a_question_paused_while_open_is_asked_once_and_goes_on_after_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        let (run, id) = asking(&engine, &fake, "k").await;
        assert!(engine.pause(&run).await.unwrap());
        // Answered while paused: recorded, and the run waits for its resume to go on.
        engine
            .answer(&run, "decide", &id, pick("ship", None), person(true))
            .await
            .unwrap();
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Paused);
        assert_eq!(fake.called("publish"), 0);
        assert!(engine.resume(&run).await.unwrap());
        engine.idle().await;
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Completed);
        assert_eq!(
            statuses(&engine, &run)[1],
            step_status("decide", StepStatus::Completed, 1)
        );

        // Paused and resumed while open: the same question stays, asked once.
        let (run, id) = asking(&engine, &fake, "open").await;
        assert!(engine.pause(&run).await.unwrap());
        assert!(engine.resume(&run).await.unwrap());
        engine.idle().await;
        let open = engine.store.question(&run, "decide").unwrap().unwrap();
        assert_eq!(open.id, id);
        let run_now = summary(&engine, &run).await;
        assert_eq!(run_now.status, RunStatus::Waiting);
        assert_eq!(
            statuses(&engine, &run)[1],
            step_status("decide", StepStatus::Running, 1)
        );
    });
}
