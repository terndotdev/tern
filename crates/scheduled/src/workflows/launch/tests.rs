use tern_protocol::workflow::WorkflowPlanStep;

use super::*;
use crate::testing::second_opinion_plan;
use crate::workflows::layout::stages;

fn model(instance: &str, driver: &str, slug: &str) -> ModelChoice {
    ModelChoice {
        instance_id: instance.into(),
        provider: driver.into(),
        driver: Some(driver.into()),
        slug: slug.into(),
        name: slug.into(),
        short_name: slug.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    }
}

fn setup() -> Setup {
    Setup {
        project: ProjectId("project-1".into()),
        first: model("codex", "codex", "gpt-5").selection(),
        second: model("claudeAgent", "claudeAgent", "opus").selection(),
        comparison: model("codex", "codex", "gpt-5").selection(),
    }
}

#[test]
fn the_second_answer_comes_from_another_provider_where_there_is_one() {
    let gpt = model("codex", "codex", "gpt-5");
    let mini = model("codex", "codex", "gpt-5-mini");
    let old = ModelChoice {
        is_legacy: true,
        ..model("claudeAgent", "claudeAgent", "opus-3")
    };
    let opus = model("claudeAgent", "claudeAgent", "opus");
    // Another account of the same provider has the same models.
    let work = model("codex-work", "codex", "gpt-5");
    let second = |models: &[ModelChoice]| {
        second_model(models, &gpt.selection()).map(|model| model.selection())
    };
    let all = [gpt.clone(), mini.clone(), work, old.clone(), opus.clone()];
    assert_eq!(second(&all), Some(opus.selection()));
    assert_eq!(
        second(&[gpt.clone(), old, mini.clone()]),
        Some(mini.selection())
    );
    assert_eq!(second(std::slice::from_ref(&gpt)), Some(gpt.selection()));
    assert_eq!(second(&[]), None);
}

#[test]
fn only_models_that_can_be_kept_to_reading_answer() {
    let free = ModelChoice {
        runtime_modes: Some(vec!["full-access".into()]),
        ..model("other", "other", "free")
    };
    let careful = ModelChoice {
        runtime_modes: Some(vec!["approval-required".into(), "full-access".into()]),
        ..model("other", "other", "careful")
    };
    let any = model("codex", "codex", "gpt-5");
    let offered = answering(vec![free, careful.clone(), any.clone()]);
    assert_eq!(offered, [careful, any]);
}

#[test]
fn a_start_sent_again_unchanged_keeps_its_key_and_a_changed_one_does_not() {
    let mut starts = Starts::default();
    let first = starts
        .next(&setup(), "  Cache it?\nOr index it?\n")
        .unwrap();
    assert_eq!(first.title.as_deref(), Some("Cache it?"));
    assert_eq!(first.input["question"], "Cache it?\nOr index it?");
    assert_eq!(
        starts.next(&setup(), "Cache it?\nOr index it?"),
        Ok(first.clone())
    );

    let asked_otherwise = starts.next(&setup(), "Cache it?").unwrap();
    assert_ne!(asked_otherwise.idempotency_key, first.idempotency_key);
    let another_model = Setup {
        second: setup().first,
        ..setup()
    };
    let asked_of_another = starts.next(&another_model, "Cache it?").unwrap();
    assert_ne!(
        asked_of_another.idempotency_key,
        asked_otherwise.idempotency_key
    );
}

#[test]
fn a_question_the_server_would_refuse_is_not_sent() {
    let mut starts = Starts::default();
    let mut ask = |question: &str| starts.next(&setup(), question).map(|_| ());
    assert_eq!(ask(" \n"), Err(QuestionError::Empty));
    // The server counts UTF-16 units, two for each of these.
    let longest = "🦀".repeat(QUESTION_LIMIT / 2);
    assert_eq!(ask(&longest), Ok(()));
    assert_eq!(ask(&format!("{longest}!")), Err(QuestionError::TooLong));
}

#[test]
fn a_second_opinion_asks_two_agents_side_by_side_then_a_third_then_the_user() {
    let plan = second_opinion_plan(&setup().plan());
    assert_eq!(agent_calls(&plan), 3);
    let names = |stage: Vec<&WorkflowPlanStep>| -> Vec<String> {
        stage.iter().map(|step| step.name.clone()).collect()
    };
    let stages: Vec<_> = stages(&plan).into_iter().map(names).collect();
    assert_eq!(
        stages,
        [
            vec!["first-answer", "second-answer"],
            vec!["compare"],
            vec!["decide"]
        ]
    );
}
