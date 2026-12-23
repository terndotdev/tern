//! What tern calls its own workflows and their steps, in words. The server
//! names them by ids, and one this version of tern does not know shows by its
//! id.

use tern_l10n::Locale;

use super::launch::SECOND_OPINION;

pub fn workflow(name: &str, locale: Locale) -> &str {
    let names = match name {
        SECOND_OPINION => ["Second opinion", "다른 의견 듣기"],
        _ => return name,
    };
    names[locale as usize]
}

/// The step named `step` of the workflow named `workflow`.
pub fn step<'a>(workflow: &str, step: &'a str, locale: Locale) -> &'a str {
    let names = match (workflow, step) {
        (SECOND_OPINION, "first-answer") => ["First answer", "첫 번째 답변"],
        (SECOND_OPINION, "second-answer") => ["Second answer", "두 번째 답변"],
        (SECOND_OPINION, "compare") => ["Comparison", "답변 비교"],
        (SECOND_OPINION, "decide") => ["Decision", "결정"],
        _ => return step,
    };
    names[locale as usize]
}
