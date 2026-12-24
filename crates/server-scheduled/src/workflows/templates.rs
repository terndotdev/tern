//! The workflows tern comes with, each in a module of its own.
//!
//! A run keeps the version of the template it started with and builds its plan again whenever it
//! goes on, so the plan of a version that shipped never changes: a change to its steps, to what
//! they read or to where they lead is a new version, beside the one its runs still follow.

pub mod compare_implementations;
pub mod implement_review;
pub mod second_opinion;

use serde_json::Value;

use super::engine::Template;
use super::returns::RETURNS;

/// Every version of every template, in the order clients list them.
pub fn builtin() -> Vec<Template> {
    vec![
        second_opinion::template(),
        implement_review::template(),
        compare_implementations::template(),
    ]
}

/// Which of `words`, given in lower case, an agent's answer ends with after `label`, or what it
/// returned in the field of that name when its step declares what it returns. `None` when its last
/// line says something else, or its provider ended it early.
fn conclusion(output: &Value, label: &str, words: &[&'static str]) -> Option<&'static str> {
    if let Some(returned) = output.get(RETURNS) {
        let said = returned[label.to_lowercase()].as_str()?;
        return words.iter().find(|known| **known == said).copied();
    }
    if output["notice"].is_string() {
        return None;
    }
    let mut lines = output["answer"].as_str()?.lines().rev();
    let (said, word) = lines
        .find(|line| !line.trim().is_empty())?
        .split_once(':')?;
    // An agent may set the line in bold or as code.
    let plain = |text: &str| {
        text.trim_matches(|at: char| !at.is_alphanumeric())
            .to_lowercase()
    };
    if plain(said) != label.to_lowercase() {
        return None;
    }
    words.iter().find(|known| plain(word) == **known).copied()
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;
    use crate::workflows::engine::ParameterKind;
    use crate::workflows::plan::{PlanStep, Source, Target, Transition};

    /// What tern's app has names for, in the languages it speaks.
    const SAID: &str = include_str!("../../../scheduled/src/workflows/names/said.json");

    /// What a template says to a person: the names of its inputs, its steps' ids, the questions,
    /// choices and endings its plan words itself, and what its own step says of the others.
    fn said(template: &Template) -> Value {
        let model = json!({ "instanceId": "codex", "model": "{model}" });
        let mut input: Map<String, Value> = Map::new();
        for parameter in &template.parameters {
            let value = match parameter.kind {
                ParameterKind::Model | ParameterKind::ProjectModel => model.clone(),
                ParameterKind::Project | ParameterKind::Text { .. } => json!("words"),
            };
            input.insert(parameter.name.to_string(), value);
        }
        let plan = (template.plan)(&input.into()).unwrap();
        let mut questions: Vec<Value> = Vec::new();
        let mut endings: Vec<Value> = Vec::new();
        let mut choices = Map::new();
        let add = |to: &mut Vec<Value>, text: Value| {
            if !to.contains(&text) {
                to.push(text);
            }
        };
        for step in &plan.steps {
            if let Some(ask) = &step.ask {
                if let Source::Value(title) = &ask.title {
                    add(&mut questions, title.clone());
                }
                for choice in &ask.choices {
                    choices.insert(choice.value.clone(), json!(choice.description));
                }
            }
            for ending in endings_of(step) {
                add(&mut endings, json!(ending));
            }
        }
        let steps: Vec<&str> = plan.steps.iter().map(|step| step.id.as_str()).collect();
        let inputs = template.parameters.iter().map(|known| &*known.name);
        json!({
            "inputs": inputs.collect::<Vec<_>>(),
            "steps": steps,
            "questions": questions,
            "lines": lines(&template.workflow),
            "choices": choices,
            "endings": endings,
        })
    }

    /// Each line that the step before a question can have in its text, but for an agent's.
    fn lines(workflow: &str) -> Vec<String> {
        let changes = |files: u32| json!({ "branch": "{branch}", "files": files, "added": 3 * files, "deleted": files });
        let mut lines: Vec<String> = Vec::new();
        let mut add = |line: &str| {
            if !line.is_empty() && !lines.iter().any(|known| known == line) {
                lines.push(line.to_owned());
            }
        };
        if workflow == implement_review::WORKFLOW {
            for (files, checks, verdict, last) in [
                (1, "passed", "clean", false),
                (2, "failed", "findings", false),
                (2, "not run", "fine", true),
                (2, "fine", "clean", true),
            ] {
                let work = format!("Verification: {checks}");
                let review = format!("Review: {verdict}");
                let input = json!({
                    "work": { "answer": work }, "changes": changes(files),
                    "review": { "answer": review }, "last": last,
                });
                let summary = implement_review::summary(input.as_object().unwrap());
                let text = summary["text"].as_str().unwrap().lines();
                text.filter(|line| ![work.as_str(), &review].contains(line))
                    .for_each(&mut add);
            }
        }
        if workflow == compare_implementations::WORKFLOW {
            use compare_implementations::{A, B, line};
            for (files, checks) in [
                (0, "not reported"),
                (1, "passed"),
                (2, "failed"),
                (2, "not run"),
            ] {
                for one in [A, B] {
                    add(&line(one.name, &changes(files), checks));
                }
            }
        }
        lines
    }

    fn endings_of(step: &PlanStep) -> Vec<&str> {
        let targets = match &step.next {
            Transition::To(target) => vec![target],
            Transition::Branch {
                cases, otherwise, ..
            } => {
                let cases = cases.iter().map(|(_, target)| target);
                cases.chain([otherwise]).collect()
            }
        };
        let details = targets.into_iter().filter_map(|target| match target {
            Target::End(end) => end.detail.as_deref(),
            _ => None,
        });
        details.collect()
    }

    /// The app shows these in its own words, so what is new here needs a name there too: add it
    /// to `said.json`, then to `texts.rs` beside it.
    #[test]
    fn the_app_knows_all_that_the_templates_say() {
        let said: Map<String, Value> = builtin()
            .iter()
            .map(|template| (template.workflow.clone(), said(template)))
            .collect();
        let known: Value = serde_json::from_str(SAID).unwrap();
        let said = Value::Object(said);
        assert_eq!(said, known, "{said:#}");
    }

    #[test]
    fn only_a_last_line_that_says_so_concludes_an_answer() {
        let verdict = |answer: &str| {
            conclusion(
                &json!({ "answer": answer }),
                "Review",
                &["clean", "findings"],
            )
        };
        for clean in [
            "Fine.\n\nReview: clean",
            "Fine.\n**Review: clean**\n\n",
            "review: `Clean`.",
        ] {
            assert_eq!(verdict(clean), Some("clean"), "{clean}");
        }
        assert_eq!(verdict("1. A lock.\nReview: findings"), Some("findings"));
        for unclear in [
            "",
            "Fine.",
            "Review: clean\n\nBut look at the lock again.",
            "Review: clean or findings",
            "Verification: passed",
            "The review: clean",
        ] {
            assert_eq!(verdict(unclear), None, "{unclear}");
        }
        let cut = json!({ "answer": "Review: clean", "notice": "It reached its output limit" });
        assert_eq!(conclusion(&cut, "Review", &["clean"]), None);
    }
}
