//! `customSkills` patches, tern's own: each entry replaces one skill whole and `null` removes it,
//! by the Agent Skills rules Claude Code and Codex read, since a name is also a folder.

use serde_json::{Value, json};

/// The skills after `patch`.
pub(super) fn skills(current: &Value, patch: &Value) -> Result<Value, String> {
    let patch = patch.as_object().ok_or("Expected skills by name.")?;
    let mut skills = current.as_object().cloned().unwrap_or_default();
    for (name, entry) in patch {
        let name = name.trim();
        if entry.is_null() {
            skills.shift_remove(name);
            continue;
        }
        let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        // An empty part is a hyphen at either end, two in a row, or no name.
        if name.len() > 64 || name.split('-').any(str::is_empty) || !name.bytes().all(allowed) {
            return Err(format!("\"{name}\" is not a valid skill name."));
        }
        let text = |key: &str, max: usize| match entry[key].as_str().map(str::trim) {
            Some(text) if !text.is_empty() && text.chars().count() <= max => Ok(text),
            _ => Err(format!("{name}: {key} must be 1 to {max} characters.")),
        };
        let skill = json!({
            "description": text("description", 1024)?,
            "instructions": text("instructions", 100_000)?,
        });
        skills.insert(name.to_owned(), skill);
    }
    Ok(Value::Object(skills))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(description: &str, instructions: &str) -> Value {
        json!({"description": description, "instructions": instructions})
    }

    #[test]
    fn an_entry_replaces_its_skill_and_null_removes_it() {
        let current = json!({"review": entry("Reviews.", "Read it."), "old": entry("a", "b")});
        let next = skills(
            &current,
            &json!({"old": null, " ship ": entry("  Ships it. ", "\nRun the release.\n")}),
        )
        .unwrap();
        assert_eq!(
            next,
            json!({"review": current["review"], "ship": entry("Ships it.", "Run the release.")})
        );
    }

    #[test]
    fn names_the_agents_cannot_read_are_refused() {
        let skill = entry("a", "b");
        for name in ["Review", "a b", "-a", "a-", "a--b", "a_b", "../x", "", "가"] {
            assert!(
                skills(&json!({}), &json!({(name): skill})).is_err(),
                "{name}"
            );
        }
        assert!(skills(&json!({}), &json!({("a".repeat(65)): skill})).is_err());
        assert!(skills(&json!({}), &json!({("a".repeat(64)): skill})).is_ok());
        // One saved by hand under such a name can still be removed.
        assert_eq!(
            skills(&json!({"Odd": skill}), &json!({"Odd": null})),
            Ok(json!({}))
        );
    }

    #[test]
    fn a_skill_needs_a_description_and_instructions() {
        for skill in [
            entry(" ", "b"),
            entry("a", ""),
            json!({"description": "a"}),
            entry(&"x".repeat(1025), "b"),
            json!("text"),
        ] {
            assert!(skills(&json!({}), &json!({"a": skill})).is_err());
        }
    }
}
