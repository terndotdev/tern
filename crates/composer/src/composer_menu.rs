//! The composer's `@` file mentions, `/` commands and `$` skills: when
//! typing opens the menu, what it lists for the query, and the text a choice
//! leaves.
//!
//! Ported from `detectComposerTrigger` and `serializeComposerFileLink` in
//! `upstream/packages/shared/src/composerTrigger.ts`, the slash menu of
//! `upstream/apps/web/src/components/chat/useComposerMenuItems.ts` and
//! `composerSlashCommandSearch.ts`, `searchProviderSkills` in
//! `upstream/apps/web/src/providerSkillSearch.ts`, and the ranking of
//! `upstream/packages/shared/src/searchRanking.ts`.

use std::ops::Range;

use tern_protocol::server::{ProviderSkill, ProviderSlashCommand, ServerProvider};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};

/// What the text before the caret asks the menu for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    /// `@`: a file of the project.
    Path,
    /// `/`: a command.
    Command,
    /// `$`, or another currency sign: a skill.
    Skill,
}

/// The word the menu completes, and what it searches for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub kind: TriggerKind,
    /// The word after its `@`, `/` or `$`, up to the caret.
    pub query: String,
    /// The bytes of the word, its sign included, that a choice replaces.
    pub range: Range<usize>,
}

/// The menu `text` opens with the caret at byte `cursor`, if any. `@` opens
/// files at the start of a word, and `/` opens commands at the start of a
/// line, unless the word is a path such as `/src/a.rs`. `$`, or any currency
/// sign, opens skills at the start of a word, unless the word is an amount
/// such as `$5`.
pub fn detect(text: &str, cursor: usize) -> Option<Trigger> {
    let mut cursor = cursor.min(text.len());
    while !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let before = &text[..cursor];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(index, c)| index + c.len_utf8());
    let word = &text[start..cursor];
    let sign = word.chars().next()?;
    let kind = match sign {
        '@' => TriggerKind::Path,
        '/' => {
            let line_start = before[..start].rfind('\n').map_or(0, |index| index + 1);
            if !text[line_start..start].trim().is_empty() || is_path_word(text, start, cursor) {
                return None;
            }
            TriggerKind::Command
        }
        sign if sign.general_category() == GeneralCategory::CurrencySymbol => {
            if is_amount(&word[sign.len_utf8()..]) {
                return None;
            }
            TriggerKind::Skill
        }
        _ => return None,
    };
    Some(Trigger {
        kind,
        query: word[sign.len_utf8()..].to_owned(),
        range: start..cursor,
    })
}

/// Whether the word after a currency sign is an amount, such as `5`,
/// `9.99`, `10k` or `5),`, as upstream's `isCurrencyAmountQuery` reads it.
fn is_amount(query: &str) -> bool {
    let rest = query.strip_prefix('.').unwrap_or(query);
    let Some(rest) = rest.strip_prefix(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit() || ",._".contains(c));
    let rest = match rest.strip_prefix(['e', 'E']) {
        Some(exponent) if exponent.starts_with(|c: char| c.is_ascii_digit()) => {
            exponent.trim_start_matches(|c: char| c.is_ascii_digit())
        }
        _ => rest
            .strip_prefix(['k', 'K', 'm', 'M', 'b', 'B', 't', 'T'])
            .unwrap_or(rest),
    };
    rest.chars().all(|c| ".,;:!?)".contains(c))
}

/// Whether the word at `start` holds a second `/` or a `\`, even after the
/// caret, which makes it a path rather than a command.
fn is_path_word(text: &str, start: usize, cursor: usize) -> bool {
    let end = text[cursor..]
        .find(char::is_whitespace)
        .map_or(text.len(), |offset| cursor + offset);
    text[start + 1..end].contains(['/', '\\'])
}

/// Where a choice's `replacement` goes: the trigger's word, and one space
/// after it when the replacement ends in one, so it does not leave two.
pub fn replacement_range(text: &str, trigger: &Trigger, replacement: &str) -> Range<usize> {
    let end = trigger.range.end;
    if replacement.ends_with(' ') && text[end..].starts_with(' ') {
        trigger.range.start..end + 1
    } else {
        trigger.range.clone()
    }
}

/// What choosing a command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    /// Opens the model menu, leaving no text.
    Model,
    /// Leaves `/name ` for the provider to run when the message is sent.
    Provider(String),
    /// Leaves `$name `, which invokes the skill.
    Skill(String),
    /// Leaves `/side ` or `/btw `, which asks the rest of the message in a
    /// new side chat.
    SideChat(&'static str),
}

impl CommandAction {
    /// The text the command leaves in the composer, or `None` when it acts
    /// at once.
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Model => None,
            Self::Provider(name) => Some(format!("/{name} ")),
            Self::Skill(name) => Some(format!("${name} ")),
            Self::SideChat(name) => Some(format!("/{name} ")),
        }
    }
}

/// A row of the command menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandItem {
    pub action: CommandAction,
    /// Such as `/model` or `/skill:review`.
    pub label: String,
    /// What it does, when known.
    pub description: Option<String>,
}

/// The commands and skills of the selected provider.
#[derive(Debug, Clone, Copy, Default)]
pub struct Catalog<'a> {
    pub commands: &'a [ProviderSlashCommand],
    pub skills: &'a [ProviderSkill],
}

/// The commands and skills `provider` offers in `cwd`: those it found there,
/// or else those of the machine.
pub fn catalog<'a>(provider: &'a ServerProvider, cwd: Option<&str>) -> Catalog<'a> {
    let snapshot = cwd.and_then(|cwd| {
        provider
            .workspace_snapshots
            .as_deref()?
            .iter()
            .find(|snapshot| snapshot.cwd == cwd)
    });
    match snapshot {
        Some(snapshot) => Catalog {
            commands: &snapshot.slash_commands,
            skills: &snapshot.skills,
        },
        None => Catalog {
            commands: &provider.slash_commands,
            skills: &provider.skills,
        },
    }
}

/// Where the command menu opens, which narrows what it offers.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    /// Whether the `/` starts the message. The provider runs its commands
    /// only there.
    pub message_start: bool,
    /// Whether the command would be the whole message, with nothing after it
    /// or attached, which `/compact` needs.
    pub whole_message: bool,
    /// Whether skills join the commands. They always show after `$`.
    pub skills: bool,
    /// What `/side` and `/btw` say they do, in the user's language, when
    /// the thread on screen can start a side chat. They are left out
    /// otherwise.
    pub side_chat: Option<[&'static str; 2]>,
}

/// The rows of the command menu for `query`, best first. `model` describes
/// `/model` in the user's language.
pub fn commands(catalog: Catalog, place: Place, model: &str, query: &str) -> Vec<CommandItem> {
    let skills = if place.skills {
        menu_skills(catalog.skills)
    } else {
        Vec::new()
    };
    let mut items = vec![CommandItem {
        action: CommandAction::Model,
        label: "/model".to_owned(),
        description: Some(model.to_owned()),
    }];
    if let Some(descriptions) = place.side_chat {
        items.extend(
            crate::side_chat::COMMANDS
                .into_iter()
                .zip(descriptions)
                .map(|(name, description)| CommandItem {
                    action: CommandAction::SideChat(name),
                    label: format!("/{name}"),
                    description: Some(description.to_owned()),
                }),
        );
    }
    if place.message_start {
        items.extend(
            catalog
                .commands
                .iter()
                .filter(|command| {
                    !skills
                        .iter()
                        .any(|skill| skill.name.trim().eq_ignore_ascii_case(command.name.trim()))
                })
                .filter(|command| command.name != "compact" || place.whole_message)
                .map(|command| CommandItem {
                    action: CommandAction::Provider(command.name.clone()),
                    label: format!("/{}", command.name),
                    description: command
                        .description
                        .clone()
                        .or_else(|| command.input.as_ref().map(|input| input.hint.clone())),
                }),
        );
    }
    let skill_items = skills.iter().map(|skill| CommandItem {
        action: CommandAction::Skill(skill.name.clone()),
        label: format!("/skill:{}", skill.name),
        description: skill
            .short_description
            .clone()
            .or_else(|| skill.description.clone()),
    });
    items.extend(skill_items);

    let query = query.trim().trim_start_matches('/').to_lowercase();
    if query.is_empty() {
        return items;
    }
    let mut ranked: Vec<(u64, String, CommandItem)> = items
        .into_iter()
        .filter_map(|item| {
            let score = match &item.action {
                CommandAction::Skill(name) => {
                    let skill = skills.iter().find(|skill| &skill.name == name)?;
                    score_skill_item(skill, &query)?
                }
                CommandAction::Model => {
                    score_command("model", item.description.as_deref(), &query)?
                }
                CommandAction::SideChat(name) => {
                    score_command(name, item.description.as_deref(), &query)?
                }
                CommandAction::Provider(name) => {
                    score_command(&name.to_lowercase(), item.description.as_deref(), &query)?
                }
            };
            let tie = match &item.action {
                CommandAction::Model => "0\0model".to_owned(),
                CommandAction::SideChat(name) => format!("0\u{1}{name}"),
                CommandAction::Provider(name) => format!("1\0{name}"),
                CommandAction::Skill(name) => format!("2\0{name}"),
            };
            Some((score, tie, item))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, item)| item).collect()
}

/// The skills of the `$` menu for `query`, the best match first.
pub fn skills<'a>(catalog: Catalog<'a>, query: &str) -> Vec<&'a ProviderSkill> {
    let skills = menu_skills(catalog.skills);
    let query = query
        .trim()
        .trim_start_matches(|c: char| c.general_category() == GeneralCategory::CurrencySymbol)
        .to_lowercase();
    if query.is_empty() {
        return skills;
    }
    let mut ranked: Vec<(u64, String, &ProviderSkill)> = skills
        .into_iter()
        .filter_map(|skill| {
            let score = score_skill(skill, &query)?;
            let tie = format!("{}\0{}", skill_label(skill).to_lowercase(), skill.name);
            Some((score, tie, skill))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, skill)| skill).collect()
}

/// What a skill is called on screen: its display name, else its name.
pub fn skill_label(skill: &ProviderSkill) -> &str {
    skill
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&skill.name)
}

/// The skills the user may start, once each by name.
fn menu_skills(skills: &[ProviderSkill]) -> Vec<&ProviderSkill> {
    let mut seen: Vec<String> = Vec::new();
    skills
        .iter()
        .filter(|skill| skill.enabled && skill.user_invocable != Some(false))
        .filter(|skill| {
            let name = skill.name.trim().to_lowercase();
            let new = !seen.contains(&name);
            seen.push(name);
            new
        })
        .collect()
}

fn score_command(name: &str, description: Option<&str>, query: &str) -> Option<u64> {
    let description = description.unwrap_or_default().to_lowercase();
    [
        score_match(name, query, &Bases::name(0, 100), &['-', '_', '/']),
        score_match(&description, query, &Bases::text(20), &[' ', '-', '_', '/']),
    ]
    .into_iter()
    .flatten()
    .min()
}

fn score_skill_item(skill: &ProviderSkill, query: &str) -> Option<u64> {
    if query == "skill" {
        return Some(0);
    }
    let skill_query = query.strip_prefix("skill:").unwrap_or(query);
    if skill_query.is_empty() {
        return Some(0);
    }
    score_skill(skill, skill_query).or_else(|| "skill".starts_with(query).then_some(u64::MAX))
}

fn score_skill(skill: &ProviderSkill, query: &str) -> Option<u64> {
    let lower = |text: Option<&String>| text.map(|text| text.to_lowercase()).unwrap_or_default();
    let label = skill_label(skill).to_lowercase();
    let all = [' ', '-', '_', '/'];
    [
        score_match(
            &skill.name.to_lowercase(),
            query,
            &Bases::name(0, 100),
            &['-', '_', '/'],
        ),
        score_match(&label, query, &Bases::name(1, 110), &all),
        score_match(
            &lower(skill.short_description.as_ref()),
            query,
            &Bases::text(20),
            &all,
        ),
        score_match(
            &lower(skill.description.as_ref()),
            query,
            &Bases::text(30),
            &all,
        ),
        score_match(
            &lower(skill.scope.as_ref()),
            query,
            &Bases {
                exact: 40,
                prefix: Some(42),
                boundary: None,
                includes: Some(44),
                fuzzy: None,
            },
            &all,
        ),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// The score each kind of match starts from; lower ranks first. A kind left
/// `None` does not count.
struct Bases {
    exact: u64,
    prefix: Option<u64>,
    boundary: Option<u64>,
    includes: Option<u64>,
    fuzzy: Option<u64>,
}

impl Bases {
    /// A name: every kind of match, `exact` apart.
    fn name(exact: u64, fuzzy: u64) -> Self {
        Self {
            exact,
            prefix: Some(exact + 2),
            boundary: Some(exact + 4),
            includes: Some(exact + 6),
            fuzzy: Some(fuzzy),
        }
    }

    /// A description: no fuzzy matches.
    fn text(exact: u64) -> Self {
        Self {
            fuzzy: None,
            ..Self::name(exact, 0)
        }
    }
}

/// How well lowercase `query` matches lowercase `value`, or `None`.
fn score_match(value: &str, query: &str, bases: &Bases, markers: &[char]) -> Option<u64> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    let chars = |text: &str| text.chars().count() as u64;
    let penalty = chars(value).saturating_sub(chars(query)).min(64);
    let char_index = |byte: usize| chars(&value[..byte]);
    if value == query {
        return Some(bases.exact);
    }
    if let Some(base) = bases.prefix
        && value.starts_with(query)
    {
        return Some(base + penalty);
    }
    if let Some(base) = bases.boundary {
        let boundary = markers
            .iter()
            .filter_map(|marker| value.find(&format!("{marker}{query}")).map(|at| at + 1))
            .min();
        if let Some(at) = boundary {
            return Some(base + char_index(at) * 2 + penalty);
        }
    }
    if let Some(base) = bases.includes
        && let Some(at) = value.find(query)
    {
        return Some(base + char_index(at) * 2 + penalty);
    }
    let base = bases.fuzzy?;
    score_subsequence(value, query).map(|score| base + score)
}

/// How tightly `query`'s letters appear in order in `value`, or `None`.
fn score_subsequence(value: &str, query: &str) -> Option<u64> {
    let wanted: Vec<char> = query.chars().collect();
    let mut matched = 0;
    let mut first = None;
    let mut previous: Option<u64> = None;
    let mut gaps = 0;
    for (index, c) in value.chars().enumerate() {
        let index = index as u64;
        if c != wanted[matched] {
            continue;
        }
        first.get_or_insert(index);
        if let Some(previous) = previous {
            gaps += index - previous - 1;
        }
        previous = Some(index);
        matched += 1;
        if matched == wanted.len() {
            let span = index - first.unwrap_or(index) + 1 - wanted.len() as u64;
            let length = (value.chars().count() as u64)
                .saturating_sub(wanted.len() as u64)
                .min(64);
            return Some(first.unwrap_or(index) * 2 + gaps * 3 + span + length);
        }
    }
    None
}

/// The text a file mention puts in the message: a Markdown link named after
/// the file, as upstream sends it, such as `[main.rs](src/main.rs)`.
pub fn file_link(path: &str) -> String {
    let destination = encode_destination(path);
    let prefix = if needs_dot_slash(path) { "./" } else { "" };
    format!("[{}]({prefix}{destination})", escape_label(file_name(path)))
}

/// The last part of `path`, which a mention shows.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The name a mention of the file at `path` shows.
pub fn file_label(path: &str) -> String {
    tern_core::label_text::composed(file_name(path)).into_owned()
}

/// A file mention in a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMention {
    /// The bytes of its link.
    pub range: Range<usize>,
    pub path: String,
}

/// The file mentions in `text`: the links [`file_link`] writes, and no other.
pub fn file_mentions(text: &str) -> Vec<FileMention> {
    let mut mentions = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find('[') {
        let start = from + offset;
        from = start + 1;
        let Some(mention) = mention_at(text, start) else {
            continue;
        };
        from = mention.range.end;
        mentions.push(mention);
    }
    mentions
}

fn mention_at(text: &str, start: usize) -> Option<FileMention> {
    let rest = &text[start..];
    let label_end = rest.find(']')?;
    let destination = rest[label_end..].strip_prefix("](")?;
    let length = destination.find([')', ' ', '\n'])?;
    if !destination[length..].starts_with(')') {
        return None;
    }
    let encoded = &destination[..length];
    let decoded = decode(encoded)?;
    // Only the `./` that `file_link` adds is dropped, not one the author wrote.
    let path = match (encoded.strip_prefix("./"), decoded.strip_prefix("./")) {
        (Some(bare_encoded), Some(bare))
            if needs_dot_slash(bare) && encode_destination(bare) == bare_encoded =>
        {
            bare.to_owned()
        }
        _ => decoded,
    };
    let end = start + label_end + 2 + length + 1;
    (file_link(&path) == text[start..end]).then_some(FileMention {
        range: start..end,
        path,
    })
}

/// `text` as a message shows it: each file mention as its file's name, with
/// where those names sit in the result.
pub fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
    let mut shown = String::with_capacity(text.len());
    let mut names = Vec::new();
    let mut last = 0;
    for mention in file_mentions(text) {
        shown.push_str(&text[last..mention.range.start]);
        let start = shown.len();
        shown.push_str(&file_label(&mention.path));
        names.push(start..shown.len());
        last = mention.range.end;
    }
    shown.push_str(&text[last..]);
    (shown, names)
}

/// Escapes what Markdown would read in a link's label. Brackets become
/// numeric entities, which also keeps TeX's `\[` out.
fn escape_label(label: &str) -> String {
    let mut escaped = String::with_capacity(label.len());
    for c in label.chars() {
        match c {
            '[' => escaped.push_str("&#91;"),
            ']' => escaped.push_str("&#93;"),
            '\\' | '*' | '_' | '~' | '&' => {
                escaped.push('\\');
                escaped.push(c);
            }
            c => escaped.push(c),
        }
    }
    escaped
}

/// `encodeURI`, with the characters a link destination or a file link's
/// position would misread encoded too.
fn encode_destination(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii_alphanumeric() || ";,/:@=+$-_.!~*'".contains(c) {
            encoded.push(c);
        } else {
            let mut bytes = [0; 4];
            for byte in c.encode_utf8(&mut bytes).bytes() {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    encoded
}

/// Undoes percent-encoding. `None` when it leaves something that is not text.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut input = text.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let hex = |b: Option<u8>| (b? as char).to_digit(16);
            bytes.push((hex(input.next())? * 16 + hex(input.next())?) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}

/// Whether a relative path needs `./` so that a link reads it as a file: one
/// that looks like a URL scheme, or that does not look like a file at all.
fn needs_dot_slash(path: &str) -> bool {
    if path.is_empty() || path.starts_with(['/', '\\']) || is_drive_path(path) {
        return false;
    }
    has_scheme_prefix(path) || !looks_like_file(path)
}

fn is_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn has_scheme_prefix(path: &str) -> bool {
    let Some((scheme, _)) = path.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// Names that are files without an extension.
const EXTENSIONLESS_FILE_NAMES: &[&str] = &[
    "Makefile",
    "makefile",
    "GNUmakefile",
    "Dockerfile",
    "Containerfile",
    "Justfile",
    "justfile",
    "Rakefile",
    "Gemfile",
    "Procfile",
    "Brewfile",
    "Caddyfile",
    "Vagrantfile",
    "Jenkinsfile",
    "Podfile",
    "Fastfile",
    "BUILD",
    "WORKSPACE",
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "AUTHORS",
    "CONTRIBUTORS",
    "CHANGELOG",
    "README",
    "CODEOWNERS",
];

/// Whether a link reads `path` as a file: a folder path or a name with an
/// extension, in letters, digits and the punctuation file names use.
fn looks_like_file(path: &str) -> bool {
    if path.starts_with('#') || path.contains('\\') {
        return false;
    }
    if path
        .split('/')
        .any(|part| part == "…" || (part.len() >= 3 && part.bytes().all(|b| b == b'.')))
    {
        return false;
    }
    if path.starts_with("~/") || path.starts_with("./") || path.starts_with("../") {
        return true;
    }
    let path = strip_position(path);
    if EXTENSIONLESS_FILE_NAMES.contains(&path) {
        return true;
    }
    match path.rsplit_once('/') {
        Some((folders, last)) => {
            folders.split('/').all(|part| is_words(part, true))
                && (last.is_empty() || is_words(last, true))
        }
        None => path.rsplit_once('.').is_some_and(|(stem, extension)| {
            is_words(stem, false)
                && !extension.is_empty()
                && extension
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        }),
    }
}

/// Drops a `:12`, `:12:3` or `:12-20` position from the end.
fn strip_position(path: &str) -> &str {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let Some((rest, last)) = path.rsplit_once(':') else {
        return path;
    };
    if let Some((from, to)) = last.split_once('-') {
        return if digits(from) && digits(to) {
            rest
        } else {
            path
        };
    }
    if !digits(last) {
        return path;
    }
    match rest.rsplit_once(':') {
        Some((before, line)) if digits(line) => before,
        _ => rest,
    }
}

/// Words of file-name characters with spaces between them, as a folder or
/// file name. `at` allows `@`, which a bare name may not have, so that
/// `me@example.com` is an address.
fn is_words(text: &str, at: bool) -> bool {
    !text.is_empty()
        && !text.starts_with(' ')
        && !text.ends_with(' ')
        && text
            .chars()
            .all(|c| c == ' ' || c.is_alphanumeric() || "._$+()[]-".contains(c) || (at && c == '@'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(text: &str) -> Option<(TriggerKind, String)> {
        let cursor = text.find('|').unwrap_or(text.len());
        let text = text.replacen('|', "", 1);
        detect(&text, cursor).map(|trigger| (trigger.kind, trigger.query))
    }

    #[test]
    fn at_opens_files_only_at_a_word_start() {
        assert_eq!(trigger("@src"), Some((TriggerKind::Path, "src".into())));
        assert_eq!(trigger("look at @"), Some((TriggerKind::Path, "".into())));
        assert_eq!(
            trigger("line\n@ma|in"),
            Some((TriggerKind::Path, "ma".into()))
        );
        assert_eq!(trigger("me@example"), None);
        assert_eq!(trigger("@src done"), None);
        assert_eq!(
            trigger("한글 @파일"),
            Some((TriggerKind::Path, "파일".into()))
        );
    }

    #[test]
    fn slash_opens_commands_only_at_a_line_start() {
        assert_eq!(trigger("/"), Some((TriggerKind::Command, "".into())));
        assert_eq!(
            trigger("  /com"),
            Some((TriggerKind::Command, "com".into()))
        );
        assert_eq!(
            trigger("hi\n/mo"),
            Some((TriggerKind::Command, "mo".into()))
        );
        assert_eq!(trigger("say /mo"), None);
        assert_eq!(trigger("/src/main.rs"), None);
        // A path stays one even with the caret before its second slash.
        assert_eq!(trigger("/sr|c/main.rs"), None);
    }

    #[test]
    fn the_trigger_covers_its_word_up_to_the_caret() {
        let text = "fix @ma please";
        let found = detect(text, 7).unwrap();
        assert_eq!(found.range, 4..7);
        assert_eq!(replacement_range(text, &found, "x"), 4..7);
        let at_end = detect("fix @main please", 9).unwrap();
        assert_eq!(
            replacement_range("fix @main please", &at_end, "[main](main) "),
            4..10
        );
    }

    fn command(name: &str, description: Option<&str>) -> ProviderSlashCommand {
        ProviderSlashCommand {
            name: name.into(),
            description: description.map(Into::into),
            input: None,
        }
    }

    fn skill(name: &str) -> ProviderSkill {
        ProviderSkill {
            name: name.into(),
            description: None,
            scope: None,
            enabled: true,
            display_name: None,
            short_description: None,
            user_invocable: None,
        }
    }

    fn labels(items: &[CommandItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn a_currency_sign_opens_skills_unless_it_is_an_amount() {
        assert_eq!(trigger("$"), Some((TriggerKind::Skill, String::new())));
        assert_eq!(
            trigger("use $rev"),
            Some((TriggerKind::Skill, "rev".into()))
        );
        assert_eq!(
            trigger("€review"),
            Some((TriggerKind::Skill, "review".into()))
        );
        for amount in ["$5", "$9.99", "$10k", "$1,000", "$5),", "$.5", "$2e3"] {
            assert_eq!(trigger(amount), None, "{amount}");
        }
        assert_eq!(trigger("$5x"), Some((TriggerKind::Skill, "5x".into())));
        assert_eq!(trigger("a$b"), None);
        // The sign counts in the range a choice replaces.
        let text = "try €re";
        let found = detect(text, text.len()).unwrap();
        assert_eq!(&text[found.range], "€re");
    }

    #[test]
    fn the_skill_menu_ranks_names_first_and_hides_what_the_user_cannot_start() {
        let mut agent_only = skill("deploy");
        agent_only.user_invocable = Some(false);
        let mut off = skill("lint");
        off.enabled = false;
        let mut described = skill("audit");
        described.description = Some("review security".into());
        let skills = [skill("review"), described, skill("Review"), agent_only, off];
        let catalog = Catalog {
            commands: &[],
            skills: &skills,
        };
        let names = |query: &str| -> Vec<String> {
            super::skills(catalog, query)
                .into_iter()
                .map(|skill| skill.name.clone())
                .collect()
        };
        assert_eq!(names(""), ["review", "audit"]);
        assert_eq!(names("$rev"), ["review", "audit"]);
        assert_eq!(names("lint"), Vec::<String>::new());
    }

    #[test]
    fn the_slash_menu_can_leave_skills_out() {
        let commands = [command("review", None)];
        let skills = [skill("review")];
        let catalog = Catalog {
            commands: &commands,
            skills: &skills,
        };
        let without = Place {
            skills: false,
            ..START
        };
        // A provider command a skill would have stood for comes back.
        assert_eq!(
            labels(&super::commands(catalog, without, "", "")),
            ["/model", "/review"]
        );
        assert_eq!(
            labels(&super::commands(catalog, START, "", "")),
            ["/model", "/skill:review"]
        );
    }

    const START: Place = Place {
        message_start: true,
        whole_message: true,
        skills: true,
        side_chat: None,
    };

    #[test]
    fn the_menu_lists_model_then_provider_commands_then_skills() {
        let commands_ = [command("compact", None), command("review", None)];
        let mut hidden = skill("secret");
        hidden.user_invocable = Some(false);
        let mut off = skill("off");
        off.enabled = false;
        // A command a skill also names shows once, as the skill.
        let skills = [skill("review"), hidden, off, skill("review")];
        let catalog = Catalog {
            commands: &commands_,
            skills: &skills,
        };
        assert_eq!(
            labels(&commands(catalog, START, "Switch model", "")),
            ["/model", "/compact", "/skill:review"]
        );
    }

    #[test]
    fn side_and_btw_follow_model_where_a_side_chat_can_start() {
        let commands_ = [command("compact", None)];
        let catalog = Catalog {
            commands: &commands_,
            skills: &[],
        };
        let place = Place {
            side_chat: Some(["Ask in a side chat", "Same as /side"]),
            ..START
        };
        let items = commands(catalog, place, "Switch model", "");
        assert_eq!(labels(&items), ["/model", "/side", "/btw", "/compact"]);
        assert_eq!(items[1].action.text().as_deref(), Some("/side "));
        assert_eq!(items[2].action.text().as_deref(), Some("/btw "));
        assert_eq!(labels(&commands(catalog, place, "", "bt")), ["/btw"]);
        // A thread that cannot start one does not offer them.
        assert_eq!(
            labels(&commands(catalog, START, "", "")),
            ["/model", "/compact"]
        );
    }

    #[test]
    fn provider_commands_run_only_at_the_message_start() {
        let commands_ = [command("compact", None), command("init", None)];
        let skills = [skill("lint")];
        let catalog = Catalog {
            commands: &commands_,
            skills: &skills,
        };
        let later = Place {
            message_start: false,
            whole_message: false,
            skills: true,
            side_chat: None,
        };
        assert_eq!(
            labels(&commands(catalog, later, "", "")),
            ["/model", "/skill:lint"]
        );
        let with_more = Place {
            message_start: true,
            whole_message: false,
            skills: true,
            side_chat: None,
        };
        assert_eq!(
            labels(&commands(catalog, with_more, "", "")),
            ["/model", "/init", "/skill:lint"]
        );
    }

    #[test]
    fn the_query_ranks_names_before_descriptions() {
        let commands_ = [
            command("compact", Some("Summarize the conversation")),
            command("summary", None),
            command("cost", None),
        ];
        let catalog = Catalog {
            commands: &commands_,
            skills: &[],
        };
        let found = commands(catalog, START, "Switch model", "sum");
        assert_eq!(labels(&found), ["/summary", "/compact"]);
        // A leading slash and case do not count.
        assert_eq!(
            labels(&commands(catalog, START, "", "/CO")),
            ["/cost", "/compact"]
        );
        // Letters in order still match a name.
        assert_eq!(labels(&commands(catalog, START, "", "cmpt")), ["/compact"]);
        assert_eq!(
            labels(&commands(catalog, START, "Switch model", "mod")),
            ["/model"]
        );
        assert!(commands(catalog, START, "", "zzz").is_empty());
    }

    #[test]
    fn skills_match_with_or_without_their_prefix() {
        let skills = [skill("deploy"), skill("lint")];
        let catalog = Catalog {
            commands: &[],
            skills: &skills,
        };
        assert_eq!(
            labels(&commands(catalog, START, "", "skill:dep")),
            ["/skill:deploy"]
        );
        assert_eq!(
            labels(&commands(catalog, START, "", "dep")),
            ["/skill:deploy"]
        );
        assert_eq!(
            labels(&commands(catalog, START, "", "skill")),
            ["/skill:deploy", "/skill:lint"]
        );
    }

    #[test]
    fn a_command_leaves_its_text_and_model_leaves_none() {
        assert_eq!(CommandAction::Model.text(), None);
        assert_eq!(
            CommandAction::Provider("compact".into()).text().as_deref(),
            Some("/compact ")
        );
        assert_eq!(
            CommandAction::Skill("lint".into()).text().as_deref(),
            Some("$lint ")
        );
    }

    #[test]
    fn a_folder_snapshot_replaces_the_machine_catalog() {
        let provider: ServerProvider = serde_json::from_value(serde_json::json!({
            "instanceId": "claude",
            "enabled": true,
            "installed": true,
            "status": "ready",
            "models": [],
            "slashCommands": [{ "name": "machine" }],
            "workspaceSnapshots": [{
                "cwd": "/w",
                "checkedAt": "2026-12-01T00:00:00Z",
                "slashCommands": [{ "name": "local" }],
                "skills": []
            }]
        }))
        .unwrap();
        assert_eq!(catalog(&provider, Some("/w")).commands[0].name, "local");
        assert_eq!(catalog(&provider, Some("/x")).commands[0].name, "machine");
        assert_eq!(catalog(&provider, None).commands[0].name, "machine");
    }

    #[test]
    fn a_mention_is_sent_as_a_link_named_after_the_file() {
        assert_eq!(file_link("src/main.rs"), "[main.rs](src/main.rs)");
        assert_eq!(file_link("README.md"), "[README.md](README.md)");
        assert_eq!(file_link("LICENSE"), "[LICENSE](LICENSE)");
        assert_eq!(
            file_link("docs/My File (1).md"),
            "[My File (1).md](docs/My%20File%20%281%29.md)"
        );
        assert_eq!(file_link("a/[id]/x_y.ts"), "[x\\_y.ts](a/%5Bid%5D/x_y.ts)");
        assert_eq!(
            file_link("문서/설명.md"),
            format!("[설명.md]({})", encode_destination("문서/설명.md"))
        );
        // Names a link would not read as files get `./`.
        assert_eq!(file_link("notes"), "[notes](./notes)");
        assert_eq!(file_link("c:x/y.rs"), "[y.rs](./c:x/y.rs)");
        assert_eq!(file_link("a#b.rs"), "[a#b.rs](./a%23b.rs)");
    }

    #[test]
    fn mentions_are_found_again_in_the_text() {
        let text = format!(
            "see {} and {} or [a](https://x.y) [b](b.rs)",
            file_link("src/main.rs"),
            file_link("notes")
        );
        let found = file_mentions(&text);
        let paths: Vec<&str> = found.iter().map(|m| m.path.as_str()).collect();
        // A link with a label of its own, `[b](b.rs)`, was written by hand.
        assert_eq!(paths, ["src/main.rs", "notes"]);
        assert_eq!(&text[found[0].range.clone()], "[main.rs](src/main.rs)");
        // A `./` the author wrote stays.
        assert_eq!(file_mentions("[a.rs](./a.rs)")[0].path, "./a.rs");
        assert!(file_mentions("[other](src/main.rs)").is_empty());
    }

    #[test]
    fn a_message_shows_mentions_by_their_file_names() {
        let text = format!("fix {} now", file_link("src/main.rs"));
        let (shown, names) = show_mentions(&text);
        assert_eq!(shown, "fix main.rs now");
        assert_eq!(&shown[names[0].clone()], "main.rs");
        // A decomposed Korean name shows composed. The link keeps its path.
        let path = "src/\u{1112}\u{1161}\u{11ab}.rs";
        let text = format!("fix {} now", file_link(path));
        let (shown, names) = show_mentions(&text);
        assert_eq!(shown, "fix 한.rs now");
        assert_eq!(&shown[names[0].clone()], "한.rs");
        assert_eq!(file_mentions(&text)[0].path, path);
    }
}
