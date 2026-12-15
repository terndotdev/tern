//! Finding commands, threads and projects in the command palette.
//!
//! Ported from `upstream/packages/shared/src/paletteSearch.ts` and
//! `filterCommandPaletteGroups` in
//! `upstream/apps/web/src/components/CommandPalette.logic.ts`. Left out:
//! folding accents, which needs Unicode normalization, the pull request and
//! reference fields tern does not list, and the match hints rows show.
//!
//! Offsets count chars, not bytes.

use jiff::Timestamp;
use tern_protocol::shell::{ThreadOpens, ThreadShell};

/// Searched threads the palette lists at most.
pub const THREAD_LIMIT: usize = 20;
/// Next to matching threads, other groups show only their best few rows.
pub const SECONDARY_LIMIT: usize = 3;
/// Recent threads listed before anything is typed.
pub const RECENT_LIMIT: usize = 12;

/// A stretch of a name that matched, in chars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub start: usize,
    pub end: usize,
}

/// How well something matched a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// What results sort by: quality times use.
    pub score: f64,
    /// About 0.3 (inside a word) to 1.5 (the whole name).
    pub quality: f64,
    /// The quality its group ranks by, when lower.
    pub group_quality: f64,
    /// Every word matched a whole word.
    pub whole_words: bool,
    /// Every word matched at a word start, without a typo.
    pub strong: bool,
    /// Where the name matched, for highlighting.
    pub ranges: Vec<Range>,
    /// When the thread was picked for this query, while that pick lasts.
    pub picked_at: Option<f64>,
    /// Picked for exactly this query.
    pub picked_exactly: bool,
}

// MARK: Folding

fn alnum(c: char) -> bool {
    c.is_alphanumeric()
}

/// An emoji or another symbol, which can be searched for, so it starts words.
fn symbol(c: char) -> bool {
    !c.is_ascii()
        && !c.is_alphanumeric()
        && !c.is_whitespace()
        && !matches!(u32::from(c),
            0x0300..=0x036f // combining marks
            | 0x2000..=0x206f // punctuation
            | 0x3000..=0x303f // CJK punctuation
            | 0xfe00..=0xfe0f // variation selectors
            | 0xff00..=0xff0f)
}

/// Chinese and Japanese have no spaces, so each ideograph or kana starts a word.
fn is_cjk(c: char) -> bool {
    matches!(u32::from(c), 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff)
}

/// `c` without case, one char for one, so offsets still read from the source.
/// A typed straight apostrophe finds a curly one.
fn fold_char(c: char) -> char {
    match c {
        '‘' | '’' => '\'',
        'ς' => 'σ',
        _ => {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(folded), None) => folded,
                _ => c,
            }
        }
    }
}

/// Whether `c` starts a word after `previous` and the one before it: after a
/// non-letter, at a camelCase or digit boundary, or at any Chinese or
/// Japanese character.
fn is_word_start(
    before: Option<char>,
    previous: Option<char>,
    c: char,
    next: Option<char>,
) -> bool {
    // "Julius’s": a possessive or contraction does not start a word.
    let after_apostrophe = matches!(previous, Some('\'' | '’')) && before.is_some_and(alnum);
    if !(alnum(c) || symbol(c)) || after_apostrophe {
        return false;
    }
    let Some(previous) = previous else {
        return true;
    };
    !alnum(previous)
        || (previous.is_lowercase() && c.is_uppercase())
        // The last capital of an acronym starts the next word: "JSONSchema".
        || (previous.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase))
        || previous.is_numeric() != c.is_numeric()
        || is_cjk(c)
}

/// A name folded for matching, with where its words start.
struct Field {
    text: Vec<char>,
    starts: Vec<bool>,
}

impl Field {
    fn new(source: &str) -> Self {
        let chars: Vec<char> = source.chars().collect();
        let at = |index: Option<usize>| index.and_then(|index| chars.get(index).copied());
        let starts = (0..chars.len())
            .map(|index| {
                is_word_start(
                    at(index.checked_sub(2)),
                    at(index.checked_sub(1)),
                    chars[index],
                    at(Some(index + 1)),
                )
            })
            .collect();
        Self {
            text: chars.into_iter().map(fold_char).collect(),
            starts,
        }
    }

    fn len(&self) -> usize {
        self.text.len()
    }

    fn word_end(&self, index: usize) -> usize {
        let mut end = index + 1;
        while end < self.len() && !self.starts[end] && alnum(self.text[end]) {
            end += 1;
        }
        end
    }

    /// Where the run of letters and digits from `index` ends, across
    /// camelCase joins.
    fn run_end(&self, index: usize) -> usize {
        let mut end = index;
        while end < self.len() && alnum(self.text[end]) {
            end += 1;
        }
        end
    }
}

/// Where `needle` is in `haystack` at or after `from`.
fn find(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&index| haystack[index..].starts_with(needle))
}

fn quote_or_space(c: char) -> bool {
    matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’') || c.is_whitespace()
}

fn double_quote(c: char) -> bool {
    matches!(c, '"' | '“' | '”')
}

/// Double quotes around the whole query ask for its words together, as typed.
fn is_exact_query(query: &str) -> bool {
    let trimmed = query.trim();
    trimmed.chars().count() > 2
        && trimmed.starts_with(double_quote)
        && trimmed.ends_with(double_quote)
}

fn fold_words(query: &str) -> String {
    let folded: String = query
        .trim_matches(quote_or_space)
        .chars()
        .map(fold_char)
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `query` folded with its whitespace collapsed, empty when there is nothing
/// to match. An exact query keeps straight double quotes around its words.
pub fn fold_query(query: &str) -> String {
    let words = fold_words(query);
    if !words.is_empty() && is_exact_query(query) {
        format!("\"{words}\"")
    } else {
        words
    }
}

/// The words of a folded exact query, or `None` when it is not exact.
fn exact_phrase(query: &str) -> Option<&str> {
    (query.len() > 2 && query.starts_with('"') && query.ends_with('"'))
        .then(|| &query[1..query.len() - 1])
}

// MARK: Matching

const WHOLE_WORD: f64 = 1.0;
/// The bonus for a name equal to the whole query lifts a whole word to this.
const WHOLE_NAME: f64 = 1.5;
const MID_WORD: f64 = 0.3;
const TYPO: f64 = 0.45;
/// Whole words typed together rank with typos and above mid-word hits.
const JOINED_WORDS: f64 = 0.6;
/// The start of a picked query counts from three letters.
const PICK_PREFIX_MIN_LENGTH: usize = 3;

const FILLER_WORDS: [&str; 10] = [
    "a", "an", "and", "for", "in", "of", "on", "the", "to", "with",
];

fn is_filler(token: &str) -> bool {
    FILLER_WORDS.contains(&token)
}

struct TokenMatch {
    score: f64,
    range: Range,
    /// Separate ranges, for words typed together.
    letters: Option<Vec<Range>>,
}

impl TokenMatch {
    fn new(score: f64, start: usize, end: usize) -> Self {
        Self {
            score,
            range: Range { start, end },
            letters: None,
        }
    }
}

/// One substitution, insertion, deletion or swap of neighbours apart; with
/// `swap_only`, only a swap.
fn within_one_edit(left: &[char], right: &[char], swap_only: bool) -> bool {
    if left.len().abs_diff(right.len()) > usize::from(!swap_only) {
        return false;
    }
    let same = left.iter().zip(right).take_while(|(a, b)| a == b).count();
    let (left, right) = (&left[same..], &right[same..]);
    let swapped = left.len() > 1
        && right.len() > 1
        && left[0] == right[1]
        && left[1] == right[0]
        && left[2..] == right[2..];
    if swap_only {
        return swapped;
    }
    swapped
        || left == right
        || (!left.is_empty() && !right.is_empty() && left[1..] == right[1..])
        || (!left.is_empty() && left[1..] == *right)
        || (!right.is_empty() && *left == right[1..])
}

/// Where `token` best matches `field`. Mid-word hits need four or more
/// characters and `mid_word`, so "del" does not find "model". Typos keep the
/// first letter except for swaps, and numbers never match with a typo.
fn match_token(
    field: &Field,
    token: &[char],
    typos: bool,
    primary: bool,
    mid_word: bool,
) -> Option<TokenMatch> {
    let first = *token.first()?;
    // A token that opens with punctuation (".ts") brings its own boundary.
    let own_boundary = !alnum(first) && !symbol(first);
    let mut best: Option<TokenMatch> = None;
    let mut at = find(&field.text, token, 0);
    while let Some(index) = at {
        if field.starts[index] || own_boundary {
            // Whole when the match ends where a word ends: "t3c" is a prefix
            // of "t3code".
            let end = index + token.len();
            let whole = end >= field.len() || field.starts[end] || !alnum(field.text[end]);
            let score = if whole {
                WHOLE_WORD
            } else {
                0.7 + 0.2 * token.len() as f64 / (field.run_end(end) - index) as f64
            };
            if best.as_ref().is_none_or(|best| score > best.score) {
                best = Some(TokenMatch::new(score, index, end));
            }
            if score == WHOLE_WORD {
                return best;
            }
        } else if mid_word && token.len() >= 4 && best.is_none() {
            best = Some(TokenMatch::new(MID_WORD, index, index + token.len()));
        }
        at = find(&field.text, token, index + 1);
    }
    // Joined words are exact, so they count without the typo pass: "vscode"
    // finds "VS Code".
    if best.as_ref().is_none_or(|best| best.score <= MID_WORD)
        && primary
        && let Some(joined) = match_joined_words(field, token)
    {
        return Some(joined);
    }
    if best.as_ref().is_some_and(|best| best.score > MID_WORD) || !typos || token.len() < 3 {
        return best;
    }
    // Numbers skip typos to keep numbers apart. Words with digits do not.
    if token.iter().any(|c| c.is_alphabetic()) {
        for index in 0..field.len() {
            if !field.starts[index] {
                continue;
            }
            // A typo keeps the first letter, unless it swaps the first two of
            // a longer word.
            let start = field.text[index];
            let first_kept = start == token[0]
                || (token.len() > 3
                    && start == token[1]
                    && field.text.get(index + 1) == Some(&token[0]));
            if !first_kept {
                continue;
            }
            let word = &field.text[index..field.run_end(index)];
            // Short tokens forgive only a swap or one missing letter: any
            // other edit of a short word matches too much.
            let short = token.len() <= 4;
            let lengths = if short {
                vec![token.len(), token.len() + 1]
            } else {
                vec![token.len(), token.len() - 1, token.len() + 1]
            };
            for length in lengths {
                if length > word.len() {
                    continue;
                }
                if within_one_edit(token, &word[..length], short && length == token.len()) {
                    return Some(TokenMatch::new(TYPO, index, index + length));
                }
            }
        }
    }
    best
}

/// Words typed together, such as "vscode" for "VS Code". Short words followed
/// by a short prefix are noise inside a name ("inth" in "in thread"), so they
/// count only at its start, before three letters, or as a whole word.
fn match_joined_words(field: &Field, token: &[char]) -> Option<TokenMatch> {
    let first_start = field.starts.iter().position(|&start| start);
    for start in 0..field.len() {
        if field.text[start] != token[0] || !field.starts[start] {
            continue;
        }
        let mut runs: Vec<Range> = Vec::new();
        let mut at = start;
        let mut rest = token;
        while !rest.is_empty() && at < field.len() {
            let end = field.word_end(at);
            if rest.len() <= end - at && field.text[at..].starts_with(rest) {
                runs.push(Range {
                    start: at,
                    end: at + rest.len(),
                });
                rest = &[];
            } else if rest.starts_with(&field.text[at..end]) {
                runs.push(Range { start: at, end });
                rest = &rest[end - at..];
                at = end;
                while at < field.len() && !field.starts[at] {
                    at += 1;
                }
            } else {
                break;
            }
        }
        let Some(&last) = runs.last() else {
            continue;
        };
        if !rest.is_empty() || runs.len() < 2 {
            continue;
        }
        let long = |run: &Range| run.end - run.start >= 3;
        if last.end == field.word_end(last.start)
            || long(&last)
            || Some(start) == first_start
            || runs[..runs.len() - 1].iter().all(long)
        {
            return Some(TokenMatch {
                score: JOINED_WORDS,
                range: Range {
                    start,
                    end: last.end,
                },
                letters: Some(runs),
            });
        }
    }
    None
}

/// A name or keyword to match, and how much a match there counts.
struct Weighted {
    field: Field,
    weight: f64,
    /// Only a whole-word match counts.
    whole_words: bool,
    /// Only a match at a word start counts, without typos.
    keyword: bool,
    /// Where the thread lives: it helps a match, but a word start there does
    /// not make the match strong.
    context: bool,
    /// A token of four or more letters may match inside a word here.
    mid_word: bool,
}

impl Weighted {
    fn new(value: &str, weight: f64) -> Self {
        Self {
            field: Field::new(value),
            weight,
            whole_words: false,
            keyword: false,
            context: false,
            mid_word: false,
        }
    }
}

struct FieldsMatch {
    quality: f64,
    whole_words: bool,
    strong: bool,
    /// Where the first field matched.
    primary_ranges: Vec<Range>,
}

/// Sorted, with overlapping ranges joined.
fn merge_ranges(mut ranges: Vec<Range>) -> Vec<Range> {
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Where `words` sit side by side in `field` as whole words, whatever
/// whitespace is between them.
fn find_whole_phrase(field: &Field, words: &[Vec<char>]) -> Option<Range> {
    let first = &words[0];
    let own_boundary = !alnum(first[0]) && !symbol(first[0]);
    let mut at = find(&field.text, first, 0);
    while let Some(start) = at {
        at = find(&field.text, first, start + 1);
        if !field.starts[start] && !own_boundary {
            continue;
        }
        let mut end = Some(start + first.len());
        for word in &words[1..] {
            let Some(after) = end else {
                break;
            };
            let mut next = after;
            while next < field.len() && field.text[next].is_whitespace() {
                next += 1;
            }
            end =
                (next > after && field.text[next..].starts_with(word)).then_some(next + word.len());
        }
        let Some(end) = end else {
            continue;
        };
        if end >= field.len() || field.starts[end] || !alnum(field.text[end]) {
            return Some(Range { start, end });
        }
    }
    None
}

/// An exact query: one field must hold its words together as typed, as whole
/// words.
fn match_exact_phrase(phrase: &str, fields: &[Weighted]) -> Option<FieldsMatch> {
    let words: Vec<Vec<char>> = phrase
        .split(' ')
        .filter(|word| !word.is_empty())
        .map(|word| word.chars().collect())
        .collect();
    if words.is_empty() {
        return None;
    }
    let mut best = 0.0_f64;
    let mut primary_range = None;
    for (position, weighted) in fields.iter().enumerate() {
        if weighted.field.len() == 0 {
            continue;
        }
        let Some(range) = find_whole_phrase(&weighted.field, &words) else {
            continue;
        };
        best = best.max(weighted.weight);
        if position == 0 {
            primary_range = Some(range);
        }
    }
    if best == 0.0 {
        return None;
    }
    let whole_name =
        primary_range.is_some_and(|range| range.start == 0 && range.end == fields[0].field.len());
    let bonus = if whole_name {
        WHOLE_NAME - WHOLE_WORD
    } else if primary_range.is_some() && words.len() > 1 {
        0.25
    } else {
        0.0
    };
    Some(FieldsMatch {
        quality: best + bonus,
        whole_words: best >= WHOLE_WORD,
        strong: true,
        primary_ranges: primary_range.into_iter().collect(),
    })
}

/// Every word of `query` must match some field. Quality is the mean of each
/// word's best weighted match, plus a bonus when the first field holds the
/// whole query or equals it.
fn match_fields(query: &str, fields: &[Weighted], typos: bool) -> Option<FieldsMatch> {
    if query.is_empty() {
        return None;
    }
    if let Some(phrase) = exact_phrase(query) {
        return match_exact_phrase(phrase, fields);
    }
    let tokens: Vec<&str> = query.split(' ').filter(|token| !token.is_empty()).collect();
    if tokens.is_empty() {
        return None;
    }
    // A phrase-style query ("fix the sidebar") carries filler words a name
    // may leave out: they count where they match but are not required.
    let filler_optional = tokens.iter().any(|token| !is_filler(token));
    let primary = fields.first().filter(|primary| primary.field.len() > 0);
    let mut primary_ranges = Vec::new();
    let (mut total, mut counted) = (0.0, 0);
    let (mut not_whole, mut strong) = (false, true);
    for token in &tokens {
        let chars: Vec<char> = token.chars().collect();
        let mut best = 0.0;
        let mut best_primary = None;
        let mut at_word_start = false;
        for (position, weighted) in fields.iter().enumerate() {
            if weighted.field.len() == 0 {
                continue;
            }
            let is_primary = position == 0;
            if best >= weighted.weight && !is_primary && at_word_start {
                continue;
            }
            let typos = typos && !weighted.keyword;
            let Some(found) = match_token(
                &weighted.field,
                &chars,
                typos,
                is_primary,
                weighted.mid_word,
            ) else {
                continue;
            };
            let floor = if weighted.whole_words {
                WHOLE_WORD
            } else if weighted.keyword {
                0.7
            } else {
                0.0
            };
            if found.score < floor {
                continue;
            }
            if found.score >= 0.7 && !weighted.context {
                at_word_start = true;
            }
            if found.score * weighted.weight > best {
                best = found.score * weighted.weight;
            }
            if is_primary {
                best_primary = Some(found);
            }
        }
        if best == 0.0 {
            if filler_optional && is_filler(token) {
                continue;
            }
            return None;
        }
        strong &= at_word_start;
        if let Some(found) = best_primary {
            primary_ranges.extend(found.letters.unwrap_or_else(|| vec![found.range]));
        }
        total += best;
        counted += 1;
        // Optional filler never decides the whole-word tier.
        if is_filler(token) {
            not_whole |= !filler_optional;
        } else {
            not_whole |= chars.len() < PICK_PREFIX_MIN_LENGTH || best < WHOLE_WORD;
        }
    }
    let mut quality = total / f64::from(counted);
    if let Some(primary) = primary {
        let whole: Vec<char> = query.chars().collect();
        if primary.field.text == whole {
            quality += WHOLE_NAME - WHOLE_WORD;
        } else if tokens.len() > 1 && find(&primary.field.text, &whole, 0).is_some() {
            quality += 0.25;
        }
    }
    Some(FieldsMatch {
        quality,
        whole_words: !not_whole,
        strong,
        primary_ranges: merge_ranges(primary_ranges),
    })
}

/// Below this, keyword prefixes match too much: "co" would list most commands.
const KEYWORD_QUERY_MIN_LENGTH: usize = 4;
/// A match only in keywords must not lift its group over a matching name.
const KEYWORD_QUALITY: f64 = 0.65;

/// Scores a command or project for a folded query: `terms[0]` is its name,
/// the rest keywords, which count less. Short queries need whole keywords.
pub fn score_terms(query: &str, terms: &[&str], typos: bool) -> Option<Match> {
    let words = exact_phrase(query).unwrap_or(query);
    // Filler words ("the ci") do not make a short query long.
    let meaningful = words
        .split(' ')
        .filter(|token| !is_filler(token))
        .collect::<Vec<_>>()
        .join(" ");
    let short = if meaningful.is_empty() {
        words
    } else {
        &meaningful
    }
    .chars()
    .count()
        < KEYWORD_QUERY_MIN_LENGTH;
    let fields: Vec<Weighted> = terms
        .iter()
        .enumerate()
        .map(|(index, term)| {
            if index == 0 {
                Weighted::new(term, 1.0)
            } else {
                // A keyword typed in full is deliberate, above a name prefix.
                Weighted {
                    whole_words: short,
                    keyword: true,
                    ..Weighted::new(term, if short { 0.8 } else { 0.6 })
                }
            }
        })
        .collect();
    let found = match_fields(query, &fields, typos)?;
    let group_quality = if found.primary_ranges.is_empty() {
        found.quality.min(KEYWORD_QUALITY)
    } else {
        found.quality
    };
    Some(Match {
        score: found.quality,
        quality: found.quality,
        group_quality,
        whole_words: found.quality >= WHOLE_WORD,
        strong: found.strong,
        ranges: found.primary_ranges,
        picked_at: None,
        picked_exactly: false,
    })
}

// MARK: Threads

const DAY_MS: f64 = 24. * 60. * 60. * 1000.;
/// Both activity recency and open counts halve every two weeks.
const RECENCY_HALF_LIFE_MS: f64 = 14. * DAY_MS;
/// Picks count for three weeks from when they were made.
const PICK_WINDOW_MS: f64 = 21. * DAY_MS;
/// Picked queries are stored this long.
const PICK_MAX_LENGTH: usize = 32;
/// Use reorders matches of about the same quality but never turns a mid-word
/// hit on a busy thread into a better result than a whole word on a quiet one.
const USE_BOOST_LIMIT: f64 = 2.5;

/// What a thread is searched by.
#[derive(Debug, Clone, Copy)]
pub struct ThreadSubject<'a> {
    pub title: &'a str,
    pub branch: Option<&'a str>,
    pub project: Option<&'a str>,
    /// When the user last wrote in it, in milliseconds since the epoch.
    pub activity_at: Option<f64>,
    pub opens: Option<&'a ThreadOpens>,
}

impl<'a> ThreadSubject<'a> {
    pub fn new(thread: &'a ThreadShell, project: Option<&'a str>) -> Self {
        Self {
            title: &thread.title,
            branch: thread.branch.as_deref(),
            project,
            activity_at: thread
                .latest_user_message_at
                .as_deref()
                .and_then(|at| at.parse::<Timestamp>().ok())
                .map(|at| at.as_millisecond() as f64),
            opens: thread.opens.as_ref(),
        }
    }

    /// When the user last used the thread: their last message or their last
    /// open, whichever is later.
    pub fn recent_use(&self) -> f64 {
        let opened = self.opens.map_or(0.0, |opens| opens.opened_at);
        self.activity_at.unwrap_or(0.0).max(opened)
    }
}

fn decay(age_ms: f64) -> f64 {
    2_f64.powf(-age_ms.max(0.0) / RECENCY_HALF_LIFE_MS)
}

/// How much use lifts a thread: 1 for a stale, never-opened thread, about 2
/// for one active today, and up to 2.5 for threads opened often.
fn usage_boost(thread: &ThreadSubject, now: f64) -> f64 {
    let recency = thread.activity_at.map_or(0.0, |at| decay(now - at));
    let opens = thread
        .opens
        .map_or(0.0, |opens| opens.score * decay(now - opens.opened_at));
    (1.0 + recency + 0.5 * (1.0 + opens).log2()).min(USE_BOOST_LIMIT)
}

/// `query` as the server stores a pick: folded, then cut to the stored length.
pub fn picked_query(query: &str) -> String {
    let cut: String = fold_words(query).chars().take(PICK_MAX_LENGTH).collect();
    cut.trim().to_owned()
}

/// The latest pick of the thread for this query, while it lasts, and whether
/// it was for exactly this query.
fn active_pick(thread: &ThreadSubject, query: &str, now: f64) -> Option<(f64, bool)> {
    let query = picked_query(query);
    let prefix = query.chars().count() >= PICK_PREFIX_MIN_LENGTH;
    let (mut exact, mut latest): (Option<f64>, Option<f64>) = (None, None);
    for pick in thread.opens.map_or(&[][..], |opens| &opens.picks) {
        if now - pick.at > PICK_WINDOW_MS {
            continue;
        }
        if pick.query == query && exact.is_none_or(|at| pick.at > at) {
            exact = Some(pick.at);
        }
        let matches = pick.query == query || (prefix && pick.query.starts_with(&query));
        if matches && latest.is_none_or(|at| pick.at > at) {
            latest = Some(pick.at);
        }
    }
    exact.map(|at| (at, true)).or(latest.map(|at| (at, false)))
}

/// What follows the prefix of a temporary branch made beside a branch named as the app.
fn without_flat_prefix(branch: &str) -> Option<&str> {
    branch
        .strip_prefix("tern-")
        .or_else(|| branch.strip_prefix("t3-"))
}

/// Without the app's worktree prefix, today's or a former one, which nearly every branch starts with.
fn searchable_branch(branch: &str) -> &str {
    for prefix in ["tern/", "t3/", "t3code/"] {
        if let Some(rest) = branch.strip_prefix(prefix)
            && rest.starts_with(|c: char| !c.is_whitespace())
        {
            return rest;
        }
    }
    match without_flat_prefix(branch) {
        Some(rest) if rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_hexdigit()) => rest,
        _ => branch,
    }
}

/// The query without the worktree prefix, so it matches the stored branch.
fn thread_field_query(query: &str) -> String {
    let phrase = exact_phrase(query);
    let words: Vec<&str> = phrase
        .unwrap_or(query)
        .split(' ')
        .enumerate()
        .map(|(index, word)| {
            let stripped = if index == 0 {
                searchable_branch(word)
            } else {
                word
            };
            // "tern-abcd" while its hex is still being typed.
            match without_flat_prefix(stripped) {
                Some(hex)
                    if (1..=8).contains(&hex.len())
                        && hex.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    hex
                }
                _ => stripped,
            }
        })
        .collect();
    let stripped = words.join(" ");
    match phrase {
        Some(_) if !stripped.is_empty() => format!("\"{stripped}\""),
        _ => stripped,
    }
}

/// Whether a field other than the title explains a match whose title shows
/// none: one holds the whole query, or, past the words the project holds,
/// the rest.
fn has_hint(query: &str, thread: &ThreadSubject, typos: bool) -> bool {
    let candidates: Vec<&str> = [thread.branch.map(searchable_branch), thread.project]
        .into_iter()
        .flatten()
        .collect();
    let holds = |text: &str, query: &str| {
        match_fields(query, &[Weighted::new(text, 1.0)], typos)
            .is_some_and(|found| !found.primary_ranges.is_empty())
    };
    let hint_for = |query: &str| candidates.iter().any(|text| holds(text, query));
    if hint_for(query) {
        return true;
    }
    let rest = query
        .split(' ')
        .filter(|token| !thread.project.is_some_and(|project| holds(project, token)))
        .collect::<Vec<_>>()
        .join(" ");
    !rest.is_empty() && rest != query && hint_for(&rest)
}

/// Scores a thread for a folded query at `now`, in milliseconds since the
/// epoch. Titles count fully, branches less, project names least.
pub fn score_thread(query: &str, thread: &ThreadSubject, now: f64, typos: bool) -> Option<Match> {
    let fields = [
        Weighted {
            mid_word: true,
            ..Weighted::new(thread.title, 1.0)
        },
        Weighted::new(thread.branch.map_or("", searchable_branch), 0.6),
        Weighted {
            context: true,
            ..Weighted::new(thread.project.unwrap_or(""), 0.25)
        },
    ];
    let field_query = thread_field_query(query);
    let found = match_fields(&field_query, &fields, typos)?;
    // With several words spread over unrelated fields, a row whose title
    // shows no match is a coincidence.
    if found.primary_ranges.is_empty()
        && field_query.contains(' ')
        && !has_hint(&field_query, thread, typos)
    {
        return None;
    }
    let pick = active_pick(thread, query, now);
    Some(Match {
        score: found.quality * usage_boost(thread, now),
        quality: found.quality,
        // A thread's whole title never lifts its group over a command or
        // project of that name: every new thread is titled "New thread".
        group_quality: found.quality.min(WHOLE_NAME - 0.01),
        whole_words: found.whole_words,
        strong: found.strong,
        ranges: found.primary_ranges,
        picked_at: pick.map(|(at, _)| at),
        picked_exactly: pick.is_some_and(|(_, exactly)| exactly),
    })
}

// MARK: Ranking

/// A group's items that matched, best first.
pub type Ranked<T> = Vec<(T, Match)>;

/// Whole words and prefixes share a class, so "Compact" does not lift one
/// group over "Compaction" in another.
fn match_class(quality: f64) -> u8 {
    if quality >= WHOLE_NAME {
        3
    } else if quality >= 0.7 {
        2
    } else if quality >= 0.4 {
        1
    } else {
        0
    }
}

/// Ranks each group's items, then the groups by their best match class,
/// keeping their order among equals. Typos are tried only when nothing
/// matched at a word start: they add noise beside real matches.
pub fn rank_groups<G, T>(
    groups: Vec<(G, Vec<T>)>,
    score: impl Fn(&G, &T, bool) -> Option<Match>,
) -> Vec<(G, Ranked<T>)> {
    let rank = |typos: bool| -> Vec<Vec<Option<Match>>> {
        groups
            .iter()
            .map(|(group, items)| items.iter().map(|item| score(group, item, typos)).collect())
            .collect()
    };
    let mut matches = rank(false);
    if !matches.iter().flatten().flatten().any(|found| found.strong) {
        matches = rank(true);
    }
    let mut ranked: Vec<(u8, G, Ranked<T>)> = groups
        .into_iter()
        .zip(matches)
        .filter_map(|((group, items), matches)| {
            let mut found: Vec<(T, Match)> = items
                .into_iter()
                .zip(matches)
                .filter_map(|(item, found)| Some((item, found?)))
                .collect();
            if found.is_empty() {
                return None;
            }
            // Use cannot lift a weaker match class above a stronger one.
            // Picks reorder word matches, keeping typos and mid-word hits
            // below them.
            let word_match = |found: &Match| match_class(found.quality).min(2);
            let exact_pick = |found: &Match| {
                if found.picked_exactly {
                    found.picked_at.unwrap_or(0.0)
                } else {
                    0.0
                }
            };
            found.sort_by(|(_, left), (_, right)| {
                word_match(right)
                    .cmp(&word_match(left))
                    .then(exact_pick(right).total_cmp(&exact_pick(left)))
                    .then(match_class(right.quality).cmp(&match_class(left.quality)))
                    .then(
                        right
                            .picked_at
                            .unwrap_or(0.0)
                            .total_cmp(&left.picked_at.unwrap_or(0.0)),
                    )
                    .then(right.whole_words.cmp(&left.whole_words))
                    .then(right.score.total_cmp(&left.score))
            });
            let best = found
                .iter()
                .map(|(_, found)| match_class(found.group_quality))
                .max()
                .unwrap_or(0);
            Some((best, group, found))
        })
        .collect();
    ranked.sort_by_key(|(best, _, _)| std::cmp::Reverse(*best));
    ranked
        .into_iter()
        .map(|(_, group, found)| (group, found))
        .collect()
}

// MARK: The palette

/// A section of the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Actions,
    /// Before anything is typed: the threads used last.
    RecentThreads,
    Threads,
    Projects,
}

/// What a row is searched by.
#[derive(Debug, Clone)]
pub enum Subject<'a> {
    /// A name, then keywords.
    Terms(Vec<&'a str>),
    Thread(ThreadSubject<'a>),
}

/// A row the palette may list.
#[derive(Debug, Clone)]
pub struct Candidate<'a, K> {
    pub key: K,
    pub subject: Subject<'a>,
    /// Listed last in its group, and not deciding where the group goes, as
    /// the thread already open is.
    pub secondary: bool,
}

/// A row to list, with where its name matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed<K> {
    pub key: K,
    pub ranges: Vec<Range>,
}

/// The palette's rows for `query`, by section, at `now` in milliseconds since
/// the epoch. Threads come in sidebar order. Before anything is typed, the
/// commands and the threads used last show. A query that starts with `>`
/// searches only the commands.
pub fn search<K>(
    query: &str,
    actions: Vec<Candidate<'_, K>>,
    threads: Vec<Candidate<'_, K>>,
    projects: Vec<Candidate<'_, K>>,
    now: f64,
) -> Vec<(Section, Vec<Listed<K>>)> {
    let actions_only = query.starts_with('>');
    let folded = fold_query(query.strip_prefix('>').unwrap_or(query));
    let plain = |candidates: Vec<Candidate<'_, K>>| -> Vec<Listed<K>> {
        candidates
            .into_iter()
            .map(|candidate| Listed {
                key: candidate.key,
                ranges: Vec::new(),
            })
            .collect()
    };
    if folded.is_empty() {
        let mut sections = vec![(Section::Actions, plain(actions))];
        if !actions_only {
            let recent = plain(recent_threads(threads));
            if !recent.is_empty() {
                sections.push((Section::RecentThreads, recent));
            }
        }
        sections.retain(|(_, rows)| !rows.is_empty());
        return sections;
    }
    let mut groups = vec![(Section::Actions, actions)];
    if !actions_only {
        groups.push((Section::Threads, threads));
        groups.push((Section::Projects, projects));
    }
    let ranked = rank_groups(groups, |_, candidate: &Candidate<'_, K>, typos| {
        let found = match &candidate.subject {
            Subject::Thread(thread) => score_thread(&folded, thread, now, typos),
            Subject::Terms(terms) => score_terms(&folded, terms, typos),
        }?;
        Some(if candidate.secondary {
            Match {
                group_quality: 0.0,
                ..found
            }
        } else {
            found
        })
    });
    let threads_match = ranked
        .iter()
        .any(|(section, _)| *section == Section::Threads);
    ranked
        .into_iter()
        .map(|(section, mut found)| {
            let limit = match section {
                Section::Threads => THREAD_LIMIT,
                _ if !actions_only && threads_match => SECONDARY_LIMIT,
                _ => found.len(),
            };
            // Secondary rows stay below the rest; the sort keeps score order.
            found.sort_by_key(|(candidate, _)| candidate.secondary);
            let rows = found
                .into_iter()
                .take(limit)
                .map(|(candidate, found)| Listed {
                    key: candidate.key,
                    ranges: found.ranges,
                })
                .collect();
            (section, rows)
        })
        .collect()
}

/// The threads used last, most recent first, leaving out the one open
/// (secondary), which would always lead.
pub fn recent_threads<K>(threads: Vec<Candidate<'_, K>>) -> Vec<Candidate<'_, K>> {
    let recent_use = |candidate: &Candidate<'_, K>| match &candidate.subject {
        Subject::Thread(thread) => thread.recent_use(),
        Subject::Terms(_) => 0.0,
    };
    let mut threads: Vec<_> = threads
        .into_iter()
        .filter(|candidate| !candidate.secondary)
        .collect();
    threads.sort_by(|left, right| recent_use(right).total_cmp(&recent_use(left)));
    threads.truncate(RECENT_LIMIT);
    threads
}

/// `ranges` of `text`, counted in chars, as byte ranges.
pub fn byte_ranges(text: &str, ranges: &[Range]) -> Vec<std::ops::Range<usize>> {
    let offsets: Vec<usize> = text
        .char_indices()
        .map(|(offset, _)| offset)
        .chain([text.len()])
        .collect();
    ranges
        .iter()
        .filter(|range| range.end < offsets.len() && range.start < range.end)
        .map(|range| offsets[range.start]..offsets[range.end])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::shell::ThreadPick;

    const NOW: f64 = 1_800_000_000_000.0;

    fn command(key: &'static str, terms: &[&'static str]) -> Candidate<'static, &'static str> {
        Candidate {
            key,
            subject: Subject::Terms(terms.to_vec()),
            secondary: false,
        }
    }

    fn thread(key: &'static str, title: &'static str) -> Candidate<'static, &'static str> {
        Candidate {
            key,
            subject: Subject::Thread(ThreadSubject {
                title,
                branch: None,
                project: None,
                activity_at: None,
                opens: None,
            }),
            secondary: false,
        }
    }

    fn used(
        mut candidate: Candidate<'static, &'static str>,
        ago_days: f64,
    ) -> Candidate<'static, &'static str> {
        if let Subject::Thread(thread) = &mut candidate.subject {
            thread.activity_at = Some(NOW - ago_days * DAY_MS);
        }
        candidate
    }

    fn keys<K: Copy>(sections: &[(Section, Vec<Listed<K>>)]) -> Vec<(Section, Vec<K>)> {
        sections
            .iter()
            .map(|(section, rows)| (*section, rows.iter().map(|row| row.key).collect()))
            .collect()
    }

    fn terms(query: &str, terms: &[&str]) -> Option<Match> {
        score_terms(&fold_query(query), terms, false)
    }

    #[test]
    fn folds_the_query() {
        assert_eq!(fold_query("  New   THREAD "), "new thread");
        assert_eq!(fold_query("“fix sidebar”"), "\"fix sidebar\"");
        assert_eq!(fold_query("'quoted'"), "quoted");
        assert_eq!(fold_query("Julius’s"), "julius's");
    }

    #[test]
    fn whole_names_beat_whole_words_beat_prefixes() {
        let name = terms("settings", &["Settings"]).unwrap();
        let word = terms("settings", &["Open settings"]).unwrap();
        let prefix = terms("sett", &["Open settings"]).unwrap();
        assert!(name.quality > word.quality && word.quality > prefix.quality);
        assert_eq!(word.ranges, [Range { start: 5, end: 13 }]);
    }

    #[test]
    fn matches_word_starts_and_camel_case_but_not_inside_words() {
        assert!(terms("bar", &["Toggle sidebar"]).is_none());
        assert!(terms("schema", &["JSONSchema"]).is_some());
        assert!(terms("json", &["JSONSchema"]).is_some());
        // Only a thread title takes a long token inside a word.
        assert!(terms("ebar", &["Toggle sidebar"]).is_none());
        let title = ThreadSubject {
            title: "Toggle sidebar",
            branch: None,
            project: None,
            activity_at: None,
            opens: None,
        };
        let inside = score_thread("ebar", &title, NOW, false).unwrap();
        assert_eq!(inside.ranges, [Range { start: 10, end: 14 }]);
        assert!(!inside.strong);
    }

    #[test]
    fn finds_words_typed_together_and_typos() {
        let joined = terms("vscode", &["Open in VS Code"]).unwrap();
        assert_eq!(
            joined.ranges,
            [Range { start: 8, end: 10 }, Range { start: 11, end: 15 }]
        );
        assert!(score_terms("githbu", &["GitHub"], false).is_none());
        let typo = score_terms("githbu", &["GitHub"], true).unwrap();
        assert!(!typo.strong);
        // Numbers never match with a typo.
        assert!(score_terms("1235", &["Issue 1234"], true).is_none());
    }

    #[test]
    fn keywords_count_less_than_names_and_short_ones_must_be_whole() {
        let name = terms("pull", &["Pull", "fetch"]).unwrap();
        let keyword = terms("fetch", &["Pull", "fetch"]).unwrap();
        assert!(name.quality > keyword.quality);
        assert!(keyword.ranges.is_empty());
        assert!(keyword.group_quality <= KEYWORD_QUALITY);
        // A short prefix of a keyword is too loose.
        assert!(terms("fet", &["Pull", "fetch"]).is_none());
    }

    #[test]
    fn exact_queries_need_their_words_together() {
        assert!(terms("\"new thread\"", &["New thread"]).is_some());
        assert!(terms("\"thread new\"", &["New thread"]).is_none());
        assert!(terms("thread new", &["New thread"]).is_some());
    }

    #[test]
    fn filler_words_are_optional() {
        assert!(terms("settings for the", &["Settings"]).is_some());
        assert!(terms("the", &["Settings"]).is_none());
    }

    #[test]
    fn threads_match_their_branch_and_project_less_than_their_title() {
        let subject = ThreadSubject {
            title: "Fix the login",
            branch: Some("tern/palette"),
            project: Some("tern"),
            activity_at: None,
            opens: None,
        };
        let by_title = score_thread("login", &subject, NOW, false).unwrap();
        let by_branch = score_thread("palette", &subject, NOW, false).unwrap();
        let by_project = score_thread("tern", &subject, NOW, false).unwrap();
        assert!(by_title.quality > by_branch.quality);
        assert!(by_branch.quality > by_project.quality);
        // The worktree prefix is not searched.
        assert!(score_thread("tern/", &subject, NOW, false).is_none());
        // A project word narrows a title match.
        assert!(score_thread("tern login", &subject, NOW, false).is_some());
        assert!(score_thread("tern logout", &subject, NOW, false).is_none());
    }

    #[test]
    fn use_reorders_matches_of_one_class() {
        let sections = search(
            "deploy",
            Vec::new(),
            vec![
                thread("stale", "Deploy script"),
                used(thread("fresh", "Deploy docs"), 0.0),
            ],
            Vec::new(),
            NOW,
        );
        assert_eq!(
            keys(&sections),
            [(Section::Threads, vec!["fresh", "stale"])]
        );
        // But never a prefix above a whole word.
        let sections = search(
            "deploy",
            Vec::new(),
            vec![
                used(thread("prefix", "Deployment"), 0.0),
                thread("word", "Deploy"),
            ],
            Vec::new(),
            NOW,
        );
        assert_eq!(
            keys(&sections),
            [(Section::Threads, vec!["word", "prefix"])]
        );
    }

    #[test]
    fn a_pick_for_the_query_lifts_a_thread() {
        let opens = ThreadOpens {
            opened_at: NOW - DAY_MS,
            score: 1.0,
            picks: vec![ThreadPick {
                query: "dep".into(),
                at: NOW - DAY_MS,
            }],
        };
        let mut picked = thread("picked", "Deploy docs");
        if let Subject::Thread(thread) = &mut picked.subject {
            thread.opens = Some(&opens);
        }
        let sections = search(
            "dep",
            Vec::new(),
            vec![used(thread("other", "Deploy script"), 0.0), picked],
            Vec::new(),
            NOW,
        );
        assert_eq!(
            keys(&sections),
            [(Section::Threads, vec!["picked", "other"])]
        );
        assert_eq!(picked_query("  DEP  "), "dep");
    }

    #[test]
    fn groups_rank_by_their_best_match_and_commands_win_ties() {
        let sections = search(
            "new thread",
            vec![command("new", &["New thread"]), command("quit", &["Quit"])],
            vec![thread("titled", "New thread")],
            vec![command("project", &["tern", "/code/tern"])],
            NOW,
        );
        assert_eq!(
            keys(&sections),
            [
                (Section::Actions, vec!["new"]),
                (Section::Threads, vec!["titled"])
            ]
        );
        // A project whose name is the query goes above prefix matches.
        let sections = search(
            "tern",
            vec![command("ternary", &["Ternary"])],
            Vec::new(),
            vec![command("project", &["tern", "/code/tern"])],
            NOW,
        );
        assert_eq!(
            keys(&sections),
            [
                (Section::Projects, vec!["project"]),
                (Section::Actions, vec!["ternary"])
            ]
        );
    }

    #[test]
    fn other_groups_shrink_beside_matching_threads() {
        let actions: Vec<_> = ["Fix a", "Fix b", "Fix c", "Fix d"]
            .iter()
            .zip(["a", "b", "c", "d"])
            .map(|(name, key)| command(key, &[name]))
            .collect();
        let only = search("fix", actions.clone(), Vec::new(), Vec::new(), NOW);
        assert_eq!(only[0].1.len(), 4);
        let beside = search(
            "fix",
            actions,
            vec![thread("t", "Fix login")],
            Vec::new(),
            NOW,
        );
        let actions = beside
            .iter()
            .find(|(section, _)| *section == Section::Actions);
        assert_eq!(actions.unwrap().1.len(), SECONDARY_LIMIT);
    }

    #[test]
    fn the_open_thread_goes_last() {
        let mut open = thread("open", "Deploy");
        open.secondary = true;
        let sections = search(
            "deploy",
            Vec::new(),
            vec![open, thread("other", "Deploy notes")],
            Vec::new(),
            NOW,
        );
        assert_eq!(keys(&sections), [(Section::Threads, vec!["other", "open"])]);
    }

    #[test]
    fn empty_query_lists_commands_then_recent_threads_recent_first() {
        let mut open = used(thread("open", "Open now"), 0.0);
        open.secondary = true;
        let opens = ThreadOpens {
            opened_at: NOW - DAY_MS,
            score: 1.0,
            picks: Vec::new(),
        };
        let mut opened = thread("opened", "Opened yesterday");
        if let Subject::Thread(thread) = &mut opened.subject {
            thread.opens = Some(&opens);
        }
        let mut threads = vec![
            thread("never", "Never used"),
            used(thread("week", "Written last week"), 7.0),
            open,
            opened,
            used(thread("hour", "Written an hour ago"), 1.0 / 24.0),
        ];
        threads.extend((0..20).map(|_| thread("old", "Old")));
        let sections = search(
            "  ",
            vec![command("new", &["New thread"])],
            threads,
            Vec::new(),
            NOW,
        );
        assert_eq!(
            sections[0],
            (
                Section::Actions,
                vec![Listed {
                    key: "new",
                    ranges: vec![]
                }]
            )
        );
        let (section, recent) = &sections[1];
        assert_eq!(*section, Section::RecentThreads);
        let recent: Vec<_> = recent.iter().map(|row| row.key).collect();
        assert_eq!(recent[..4], ["hour", "opened", "week", "never"]);
        assert_eq!(recent.len(), RECENT_LIMIT);
    }

    #[test]
    fn a_leading_angle_bracket_searches_only_commands() {
        let sections = search(
            ">new",
            vec![command("new", &["New thread"])],
            vec![thread("t", "New ideas")],
            Vec::new(),
            NOW,
        );
        assert_eq!(keys(&sections), [(Section::Actions, vec!["new"])]);
        let sections = search(
            ">",
            vec![command("new", &["New thread"])],
            vec![thread("t", "x")],
            Vec::new(),
            NOW,
        );
        assert_eq!(keys(&sections), [(Section::Actions, vec!["new"])]);
    }

    #[test]
    fn byte_ranges_follow_multibyte_text() {
        let text = "한국어 settings";
        let found = terms("settings", &[text]).unwrap();
        assert_eq!(byte_ranges(text, &found.ranges), vec![10..18]);
    }
}
