//! What tern calls its own workflows, their steps and what they ask, in words.
//! The server names steps, choices and models by ids and writes its sentences
//! in English, as [`texts`] has them. What this version of tern does not know,
//! such as a newer server's step, shows as the server sent it.

use std::borrow::Cow;

use tern_l10n::Locale;
use tern_protocol::shell::ThreadShell;
use tern_protocol::workflow::{WorkflowChoice, WorkflowRun};
use tern_providers_interface::ModelChoice;

use super::step_of;
use texts::{
    CONFIRM_CHOICES, CONFIRM_ENDINGS, CONFIRM_QUESTIONS, Choice, HELD, NUMBERED, ONE_WORD, OWN,
    Own, PARTS, Sentence, TEXTS, Texts, Words,
};

mod texts;

/// The workflow that has two models answer one question, by the id its server
/// gives it.
pub(crate) const SECOND_OPINION: &str = "second-opinion";

/// Ends a line of Markdown that the next one does not continue.
const LINE_BREAK: &str = "  ";

/// The title of `thread` as tern shows it: one that works on a workflow's step
/// says which by the step's name.
pub fn thread_title(thread: &ThreadShell, locale: Locale) -> Cow<'_, str> {
    match step_of(thread) {
        Some(origin) => {
            Names::of(&origin.workflow, locale).thread_title(&thread.title, &origin.step)
        }
        None => Cow::Borrowed(&thread.title),
    }
}

/// What the server sent for a person to read, in tern's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worded<'s> {
    /// Markdown, in which each line that is the server's own stays one.
    pub text: Cow<'s, str>,
    /// Where the code fences start in it whose code is Markdown itself: what
    /// goes out as a pull request's description, or what a reviewer wrote.
    pub markdown: Vec<usize>,
}

impl Worded<'_> {
    pub fn into_owned(self) -> Worded<'static> {
        Worded {
            text: self.text.into_owned().into(),
            markdown: self.markdown,
        }
    }
}

/// What one workflow's parts are called in the user's language.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    workflow: &'a str,
    /// `None` for a workflow that is not one of tern's own.
    texts: Option<&'static Texts>,
    models: &'a [ModelChoice],
    locale: Locale,
}

impl<'a> Names<'a> {
    /// The names in `workflow`, by the id its server gives it.
    pub fn of(workflow: &'a str, locale: Locale) -> Self {
        Self {
            workflow,
            texts: TEXTS.iter().find(|texts| texts.workflow == workflow),
            models: &[],
            locale,
        }
    }

    /// The same, with `models` by their names. One that is not among them goes
    /// by its id.
    pub fn with_models(self, models: &'a [ModelChoice]) -> Self {
        Self { models, ..self }
    }

    fn pick(&self, words: Words) -> &'static str {
        words[self.locale as usize]
    }

    pub fn workflow(&self) -> &'a str {
        self.texts
            .map_or(self.workflow, |texts| self.pick(texts.name))
    }

    /// What a run of the workflow comes to. `None` for one that says so itself.
    pub fn about(&self) -> Option<&'static str> {
        Some(self.pick(self.texts?.about))
    }

    /// What a start gives the workflow as `input`.
    pub fn input<'s>(&self, input: &'s str) -> &'s str {
        let inputs = self.texts.map_or(&[][..], |texts| texts.inputs);
        let known = inputs.iter().find(|(name, _)| *name == input);
        known.map_or(input, |(_, words)| self.pick(*words))
    }

    /// The title of `run`. One started without a title goes by its workflow, and
    /// one that a person renamed by what they called it.
    pub fn title<'s>(&self, run: &'s WorkflowRun) -> &'s str
    where
        'a: 's,
    {
        match run.started_title {
            Some(_) => &run.title,
            None => self.started_title(run),
        }
    }

    /// The title `run` was started with.
    pub fn started_title<'s>(&self, run: &'s WorkflowRun) -> &'s str
    where
        'a: 's,
    {
        let title = run.started_title.as_ref().unwrap_or(&run.title);
        match *title == self.workflow {
            true => self.workflow(),
            false => title,
        }
    }

    /// The `title` of the thread that works on `step`. The server makes it of
    /// the run's title and the step's id, which is put first here so that a
    /// long title leaves it to see. One that the user gave the thread stays.
    fn thread_title<'s>(&self, title: &'s str, step: &str) -> Cow<'s, str> {
        let name = self.step(step);
        let run = title
            .strip_suffix(step)
            .and_then(|title| title.strip_suffix(": "))
            .filter(|_| name != step);
        match run {
            Some(run) if run == self.workflow => format!("{name}: {}", self.workflow()).into(),
            Some(run) => format!("{name}: {run}").into(),
            None => title.into(),
        }
    }

    pub fn step<'s>(&self, step: &'s str) -> Cow<'s, str> {
        if let Some(name) = self.known_step(step) {
            return name.into();
        }
        // A step that can run in several rounds has the later ones' number.
        let round = number(step)
            .filter(|(_, round)| *round > 1)
            .and_then(|(step, round)| Some((self.known_step(step)?, round)));
        match round {
            Some((name, round)) => match self.locale {
                Locale::English => format!("{name} (round {round})").into(),
                Locale::Korean => format!("{round}차 {name}").into(),
            },
            None => self.numbered(step),
        }
    }

    /// What goes by `id`, a step or a choice: by its number when it is one of
    /// several of a kind, else by the id.
    fn numbered<'s>(&self, id: &'s str) -> Cow<'s, str> {
        let known = number(id).filter(|_| self.texts.is_some());
        let named = known.and_then(|(kind, number)| {
            let (_, name) = NUMBERED.iter().find(|(known, _)| *known == kind)?;
            Some(format!("{} {number}", self.pick(*name)))
        });
        named.map_or(Cow::Borrowed(id), Cow::Owned)
    }

    fn known_step(&self, step: &str) -> Option<&'static str> {
        let steps = self.texts?.steps;
        let (_, name) = steps.iter().find(|(id, _)| *id == step)?;
        Some(self.pick(*name))
    }

    /// The names of `steps` for a line or a sentence.
    pub fn steps<'s>(&self, steps: impl IntoIterator<Item = &'s str>) -> String {
        let names = steps.into_iter().map(|step| self.step(step));
        names.collect::<Vec<_>>().join(", ")
    }

    /// What a question asks, whose title the server sent.
    pub fn question<'s>(&self, title: &'s str) -> Cow<'s, str> {
        let known = self.texts.map_or(CONFIRM_QUESTIONS, |texts| {
            std::slice::from_ref(&texts.question)
        });
        self.reworded(title, known)
    }

    /// What a question goes by, or a step came to, which the server sent as
    /// `text`. What an agent wrote in it stays as it is, and so does all that is
    /// in a code fence.
    pub fn text<'s>(&self, text: &'s str) -> Worded<'s> {
        let (known, before_markdown) = match (self.texts, own(text)) {
            (Some(texts), _) => ([texts.lines, &[]], &[][..]),
            (None, Some(own)) => ([own.starts, own.goes_on], own.before_markdown),
            (None, None) => ([&[][..], &[]], &[][..]),
        };
        let mut markdown = Vec::new();
        if known.iter().all(|lines| lines.is_empty()) {
            let text = text.into();
            return Worded { text, markdown };
        }
        let mut worded = String::with_capacity(text.len());
        let mut fence = None;
        // Whether the last words outside a fence come before one of Markdown.
        let mut introduced = false;
        for (at, line) in text.split('\n').enumerate() {
            if at > 0 {
                worded.push('\n');
            }
            let is_code = fence.is_some();
            fence = fence_after(fence, line);
            if is_code {
                worded.push_str(line);
                continue;
            }
            if fence.is_some() {
                markdown.extend(introduced.then_some(worded.len()));
                introduced = false;
            } else if !line.trim().is_empty() {
                let mut before = before_markdown.iter();
                introduced = before.any(|sentence| read(sentence, line).is_some());
            }
            match self.reworded(line, known.into_iter().flatten()) {
                Cow::Owned(words) => worded.extend([&words, LINE_BREAK]),
                Cow::Borrowed(line) => worded.push_str(line),
            }
        }
        Worded {
            text: worded.into(),
            markdown,
        }
    }

    fn known_choice(&self, value: &str) -> Option<&'static Choice> {
        let choices = self.texts.map_or(CONFIRM_CHOICES, |texts| texts.choices);
        choices.iter().find(|choice| choice.value == value)
    }

    /// The choice of a question that goes by `value`.
    pub fn choice<'s>(&self, value: &'s str) -> Cow<'s, str> {
        match self.known_choice(value) {
            Some(choice) => self.pick(choice.name).into(),
            None => self.numbered(value),
        }
    }

    /// What picking `choice` does. `None` when that adds nothing to its name.
    pub fn means<'s>(&self, choice: &'s WorkflowChoice) -> Option<Cow<'s, str>> {
        let said = choice.description.as_deref()?.trim();
        if said.is_empty() || said == choice.value.trim() {
            return None;
        }
        let known = self.known_choice(&choice.value);
        let known = known.map(|known| std::slice::from_ref(&known.means));
        Some(self.reworded(said, known.unwrap_or_default()))
    }

    /// Why the run ended or waits, which the server sent as `detail`.
    pub fn detail<'s>(&self, detail: &'s str) -> Cow<'s, str> {
        let endings = self.texts.map_or(CONFIRM_ENDINGS, |texts| texts.endings);
        self.reworded(detail, endings.iter().chain(HELD))
    }

    /// `said` in tern's words, when it is one of the `known` sentences.
    fn reworded<'s>(
        &self,
        said: &'s str,
        known: impl IntoIterator<Item = &'static Sentence>,
    ) -> Cow<'s, str> {
        let mut known = known.into_iter();
        let words = known.find_map(|known| {
            let blanks = read(known.said, said)?;
            Some(self.write(self.pick(known.words), &blanks))
        });
        words.map_or(Cow::Borrowed(said), Cow::Owned)
    }

    /// `sentence` with its blanks filled in: a step and a model by what they
    /// are called, and what the server words itself in tern's words.
    fn write(&self, sentence: &str, blanks: &[(&str, &str)]) -> String {
        let mut text = String::new();
        let mut rest = sentence;
        while let Some((words, after)) = rest.split_once('{') {
            let (blank, left) = after.split_once('}').unwrap_or((after, ""));
            text.push_str(words);
            if let Some((_, value)) = blanks.iter().find(|(name, _)| *name == blank) {
                text.push_str(&match blank {
                    "step" => self.step(value),
                    "model" => self.model(value).into(),
                    _ => {
                        let part = PARTS.iter().find(|(name, _)| *name == blank);
                        self.reworded(value, part.map_or(&[][..], |(_, known)| known))
                    }
                });
            }
            rest = left;
        }
        text + rest
    }

    /// What the model `slug` is called.
    fn model<'s>(&self, slug: &'s str) -> &'s str
    where
        'a: 's,
    {
        let model = self.models.iter().find(|model| model.slug == slug);
        model.map_or(slug, |model| &model.name)
    }
}

/// What the server itself says in `text` of a user's own workflow, which is told
/// by how it starts. `None` for any other text, which is the user's or an
/// agent's.
fn own(text: &str) -> Option<&'static Own> {
    let first = text.split('\n').next().unwrap_or_default();
    let starts = |own: &&Own| own.starts.iter().any(|at| read(at.said, first).is_some());
    OWN.iter().find(starts)
}

/// The marks of the code fence that is open after `line`, when `open` was
/// before it, as Markdown has it.
fn fence_after<'s>(open: Option<&'s str>, line: &'s str) -> Option<&'s str> {
    let bare = line.trim_start_matches(' ');
    let mark = bare.chars().next().filter(|mark| matches!(mark, '`' | '~'));
    // Further in, it is a line of code of its own.
    let mark = mark.filter(|_| line.len() - bare.len() <= 3);
    let after = mark.map_or(bare, |mark| bare.trim_start_matches(mark));
    let marks = &bare[..bare.len() - after.len()];
    match open {
        Some(open) => {
            let closes = marks.starts_with(open) && after.trim().is_empty();
            (!closes).then_some(open)
        }
        None => {
            let opens = marks.len() >= 3 && !(mark == Some('`') && after.contains('`'));
            opens.then_some(marks)
        }
    }
}

/// `id` without the number at its end, and that number.
pub(super) fn number(id: &str) -> Option<(&str, u32)> {
    let (rest, number) = id.rsplit_once('-')?;
    Some((rest, number.parse().ok()?))
}

/// What `said` has in each `{blank}` of `sentence`. `None` when it is another
/// sentence.
fn read<'s>(sentence: &'static str, said: &'s str) -> Option<Vec<(&'static str, &'s str)>> {
    let (start, mut rest) = sentence.split_once('{').unwrap_or((sentence, ""));
    let mut left = said.strip_prefix(start)?;
    let mut blanks = Vec::new();
    while !rest.is_empty() {
        let (blank, after) = rest.split_once('}')?;
        let (words, next) = after.split_once('{').unwrap_or((after, ""));
        // The last words end the sentence, also when a blank has them too.
        let (value, after) = match next.is_empty() {
            true => (left.strip_suffix(words)?, ""),
            false => left.split_once(words)?,
        };
        if ONE_WORD.contains(&blank) && value.contains(char::is_whitespace) {
            return None;
        }
        blanks.push((blank, value));
        (left, rest) = (after, next);
    }
    left.is_empty().then_some(blanks)
}

#[cfg(test)]
mod tests;
