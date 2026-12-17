//! A background command that is only a timer (`isClaudeSleepTimer`): it sleeps for a finite
//! time, then at most prints the time or a note. Claude wakes the agent when it ends, so the
//! thread waits on it as it waits on a subagent. Any other step (`sleep 5 && npm run dev`) may
//! never end, so such a command is not a timer.

use std::sync::LazyLock;

use regex::Regex;

/// `CLAUDE_SLEEP_DURATION`: a number with a unit, an arithmetic expansion or a variable.
const DURATION: &str = r"(?:[0-9][0-9A-Za-z_.]*|\$\(\([0-9\s+*/%-]+\)\)|\$\{[0-9A-Za-z_]+(?::?[-=][0-9][0-9A-Za-z_.]*)?\}|\$[0-9A-Za-z_]+)";

/// `CLAUDE_SLEEP_TIMER_START`: `sleep <duration>`, then the end or a separator.
#[expect(
    clippy::expect_used,
    reason = "the only interpolation is the fixed DURATION pattern"
)]
static START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"\A[ \t\n]*sleep[ \t]+(?:{DURATION}|"{DURATION}"|'[0-9][0-9A-Za-z_.]*')[ \t]*(?:\z|;|&&|\n)"#
    ))
    .expect("the sleep pattern")
});

/// `CLAUDE_SLEEP_TIMER_REPORT`: a step that only reports. Bash separates words only with spaces
/// and tabs, so `\s` would read `true\rnpm` as `true`.
#[expect(
    clippy::expect_used,
    reason = "the short literal uses supported regex syntax"
)]
static REPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[ \t]*(?:\z|(?:date|echo|printf|true|:)(?:[ \t]|\z))")
        .expect("the report pattern")
});

/// `isClaudeSleepTimer`.
pub(crate) fn is_sleep_timer(command: &str) -> bool {
    let Some(start) = START.find(command) else {
        return false;
    };
    split_steps(&command[start.end()..])
        .is_some_and(|steps| steps.iter().all(|step| REPORT.is_match(step)))
}

/// `splitClaudeSleepTimerSteps`: splits at unquoted `;`, `&&` and newlines. Gives up on anything
/// a report never needs that could run or hide another command: pipes, `||`, a lone `&`,
/// subshells, heredocs, substitutions, `${…}`, `$'…'`, comments, and unbalanced quotes or
/// escapes.
fn split_steps(tail: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = tail.chars().collect();
    let mut steps = Vec::new();
    let mut step = String::new();
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < chars.len() {
        let char = chars[index];
        let next = chars.get(index + 1).copied();
        if quote == Some('\'') {
            if char == '\'' {
                quote = None;
            }
            step.push(char);
            index += 1;
            continue;
        }
        if char == '\\' {
            let next = next?;
            step.push(char);
            step.push(next);
            index += 2;
            continue;
        }
        if char == '`' || (char == '$' && next.is_some_and(|next| "({'\"".contains(next))) {
            return None;
        }
        if quote == Some('"') {
            if char == '"' {
                quote = None;
            }
            step.push(char);
            index += 1;
            continue;
        }
        if char == '\'' || char == '"' {
            quote = Some(char);
        } else if char == ';' || char == '\n' || (char == '&' && next == Some('&')) {
            steps.push(std::mem::take(&mut step));
            index += if char == '&' { 2 } else { 1 };
            continue;
        } else if char == '&' {
            let previous = index.checked_sub(1).map(|at| chars[at]);
            if next != Some('>') && previous != Some('>') {
                return None;
            }
        } else if "|()<#".contains(char) {
            return None;
        }
        step.push(char);
        index += 1;
    }
    if quote.is_some() {
        return None;
    }
    steps.push(step);
    Some(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_that_only_reports_is_a_timer() {
        assert!(is_sleep_timer("sleep 3600"));
        assert!(is_sleep_timer("sleep 1 && echo BG_DONE"));
        assert!(is_sleep_timer("  sleep 5m; date"));
        assert!(is_sleep_timer("sleep \"$DELAY\" && printf 'done\\n'"));
        assert!(is_sleep_timer("sleep $((60*5))"));
    }

    #[test]
    fn work_after_the_sleep_is_not_a_timer() {
        assert!(!is_sleep_timer("npm run build"));
        assert!(!is_sleep_timer("sleep 5 && npm run dev"));
        assert!(!is_sleep_timer("sleep 5 | tee log"));
        assert!(!is_sleep_timer("sleep 5 && echo $(whoami)"));
        assert!(!is_sleep_timer("sleep infinity"));
        assert!(!is_sleep_timer("sleep 5 &"));
    }
}
