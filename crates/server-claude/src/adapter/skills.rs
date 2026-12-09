//! A skill named in a prompt, as Claude runs it (`ClaudeSkillDispatch.ts`). Claude expands one
//! skill per message, and only when `/name` starts the message's last text block; everything
//! after the name, newlines and a second `/x` included, becomes its arguments.

use std::collections::HashMap;

/// What a skill dispatch needs of a skill (`ClaudeSkillTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkillTarget {
    pub path: String,
    /// Claude's `disable-model-invocation`: only a person can run it, so Claude's Skill tool
    /// refuses it.
    pub user_invocation_only: bool,
}

/// How a prompt that names skills goes to Claude (`ClaudeSkillDispatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dispatch {
    /// The whole prompt with mentions as `/name`, or `None` when the mention opens it.
    pub leading_text: Option<String>,
    /// `/name` and the text after it, to be the message's last text block.
    pub command_text: String,
}

/// One `$name` mention: where it starts (at its sign) and ends, in bytes.
struct Mention<'a> {
    name: &'a str,
    skill: &'a SkillTarget,
    start: usize,
    end: usize,
}

/// `\p{Sc}`: a currency sign.
fn is_currency_sign(c: char) -> bool {
    matches!(
        c,
        '$' | '\u{a2}'..='\u{a5}'
            | '\u{58f}'
            | '\u{60b}'
            | '\u{7fe}'..='\u{7ff}'
            | '\u{9f2}'..='\u{9f3}'
            | '\u{9fb}'
            | '\u{af1}'
            | '\u{bf9}'
            | '\u{e3f}'
            | '\u{17db}'
            | '\u{20a0}'..='\u{20c0}'
            | '\u{a838}'
            | '\u{fdfc}'
            | '\u{fe69}'
            | '\u{ff04}'
            | '\u{ffe0}'..='\u{ffe1}'
            | '\u{ffe5}'..='\u{ffe6}'
            | '\u{11fdd}'..='\u{11fe0}'
            | '\u{1e2ff}'
            | '\u{1ecb0}'
    )
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-')
}

/// An amount such as `$100`, `$5k` or `$1e6`, which is not a mention.
fn is_amount(name: &str) -> bool {
    let bytes = name.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_digit) {
        return false;
    }
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit() || **byte == b'_')
        .count();
    let rest = &name[digits..];
    rest.is_empty()
        || (rest.len() == 1 && "kKmMbBtT".contains(rest))
        || (rest.len() > 1
            && rest.starts_with(['e', 'E'])
            && rest[1..].bytes().all(|byte| byte.is_ascii_digit()))
}

/// The `$name` mentions in `prompt` (`SKILL_MENTION_PATTERN`, as the composer's inline tokens
/// read them): a currency sign at the start or after whitespace, then a name with a letter in it,
/// then whitespace or the end.
fn mentions<'a>(
    prompt: &'a str,
    skills: &'a HashMap<String, SkillTarget>,
    from: usize,
) -> Vec<Mention<'a>> {
    let mut found = Vec::new();
    let mut previous: Option<char> = None;
    for (start, sign) in prompt.char_indices() {
        let opens = previous.is_none_or(char::is_whitespace);
        previous = Some(sign);
        if !opens || !is_currency_sign(sign) {
            continue;
        }
        let name_start = start + sign.len_utf8();
        let name_len = prompt[name_start..]
            .find(|c: char| !is_name_char(c))
            .unwrap_or(prompt.len() - name_start);
        let end = name_start + name_len;
        let name = &prompt[name_start..end];
        let followed = prompt[end..].chars().next().is_none_or(char::is_whitespace);
        if name.is_empty()
            || !name.as_bytes()[0].is_ascii_alphanumeric()
            || !name.bytes().any(|byte| byte.is_ascii_alphabetic())
            || !followed
            || is_amount(name)
        {
            continue;
        }
        if let Some(skill) = skills.get(name)
            && start >= from
        {
            found.push(Mention {
                name,
                skill,
                start,
                end,
            });
        }
    }
    found
}

/// The byte offset of a UTF-16 offset into `text`, as JavaScript counts string positions.
pub(crate) fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// `planClaudeSkillDispatch`: the last skill named runs; mentions before `mentions_from` (in
/// bytes), such as handed-off history, stay text. `None` when the prompt names no skill.
pub(crate) fn plan_dispatch(
    prompt: &str,
    skills: &HashMap<String, SkillTarget>,
    mentions_from: usize,
) -> Option<Dispatch> {
    let mentions = mentions(prompt, skills, mentions_from);
    let last = mentions.last()?;
    // Only the last skill is expanded. Earlier person-only skills point at their file, since
    // Claude's Skill tool refuses them.
    let mut annotated = vec![last.name];
    let mut with_slashes = String::new();
    let mut cursor = 0;
    for mention in &mentions {
        with_slashes.push_str(&prompt[cursor..mention.start]);
        with_slashes.push('/');
        with_slashes.push_str(mention.name);
        if mention.skill.user_invocation_only && !annotated.contains(&mention.name) {
            with_slashes.push_str(&format!(
                " [The user invoked this skill. Follow the instructions at: {}]",
                mention.skill.path
            ));
            annotated.push(mention.name);
        }
        cursor = mention.end;
    }
    with_slashes.push_str(&prompt[cursor..]);
    let with_slashes = with_slashes.trim_end().to_owned();
    Some(Dispatch {
        leading_text: (!prompt[..last.start].trim().is_empty()).then_some(with_slashes),
        command_text: format!("/{}{}", last.name, &prompt[last.end..])
            .trim_end()
            .to_owned(),
    })
}

/// `parseGoalCommand(...) !== null`: Claude runs `/goal` only when it opens the prompt.
pub(crate) fn is_goal_command(text: &str) -> bool {
    text.trim()
        .strip_prefix("/goal")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skills() -> HashMap<String, SkillTarget> {
        HashMap::from([
            (
                "review".to_owned(),
                SkillTarget {
                    path: "/skills/review/SKILL.md".into(),
                    user_invocation_only: false,
                },
            ),
            (
                "deploy".to_owned(),
                SkillTarget {
                    path: "/skills/deploy/SKILL.md".into(),
                    user_invocation_only: true,
                },
            ),
        ])
    }

    #[test]
    fn the_last_skill_named_runs_with_the_text_after_it() {
        let skills = skills();
        assert_eq!(
            plan_dispatch("$review the parser", &skills, 0),
            Some(Dispatch {
                leading_text: None,
                command_text: "/review the parser".into(),
            })
        );
        assert_eq!(
            plan_dispatch("First $deploy then $review it\n", &skills, 0),
            Some(Dispatch {
                leading_text: Some(
                    "First /deploy [The user invoked this skill. Follow the instructions at: /skills/deploy/SKILL.md] then /review it".into()
                ),
                command_text: "/review it".into(),
            })
        );
    }

    #[test]
    fn amounts_unknown_names_and_handed_off_history_are_not_skills() {
        let skills = skills();
        assert_eq!(plan_dispatch("It costs $5k", &skills, 0), None);
        assert_eq!(plan_dispatch("Run $unknown now", &skills, 0), None);
        assert_eq!(plan_dispatch("a$review", &skills, 0), None);
        assert_eq!(plan_dispatch("$review, please", &skills, 0), None);
        let prompt = "Earlier: $review\n\nNow this";
        assert_eq!(
            plan_dispatch(prompt, &skills, prompt.find("Now").unwrap()),
            None
        );
    }

    #[test]
    fn goal_commands_open_the_prompt() {
        assert!(is_goal_command(" /goal ship it"));
        assert!(is_goal_command("/goal"));
        assert!(!is_goal_command("/goals"));
        assert!(!is_goal_command("set a /goal"));
    }
}
