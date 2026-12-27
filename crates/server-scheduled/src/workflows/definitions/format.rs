//! The format of a workflow definition (`docs/workflow-definitions.md`), and the [`Plan`] one is
//! compiled to.
//!
//! - A definition is data. Its steps are an agent's turn, a question to a person and tern's own
//!   operations ([`Do`]), so nothing in one is run as a command or a script, and a field this
//!   version does not know is refused rather than left out of what a person approves.
//! - One operation publishes something, a pull request, and stands for the steps that have a person
//!   confirm exactly that first ([`builtin::pull_request`]). A definition cannot leave the question
//!   out or answer it. Only the user's settings can ([`super::super::autonomy`]).
//! - An agent's prompt is fixed words. What the run was started with and what earlier steps
//!   produced is quoted after them, each in a tag, so whoever approves a definition reads all that
//!   an agent is told besides the material it works on. Characters that show nothing of what they
//!   say are refused for the same reason ([`is_hidden`]).
//! - An agent's step can say what its agent `returns` ([`Returns`]), whose fields later steps read
//!   and lead on by. One of them can be a list that a step has one agent work on each item of
//!   ([`Each`]), up to a number that is in the definition.
//! - Everything a run relies on is checked here: the names of steps, roles and inputs, the fields
//!   of outputs that steps read, and then the graph itself ([`Plan::validate`]).
//! - The same definition compiles to the same plan for good, since runs that wait for a person for
//!   months build it again. A change to what one means is a new [`FORMAT`].

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tern_server_threads::turns::intake::model_selection;
use tern_server_workflow_model::unseen::is_hidden;

use crate::workflows::agent::{
    AgentStep, StepWorktree, continuing, quoting, quoting_data, returning,
};
use crate::workflows::builtin;
use crate::workflows::engine::{Parameter, ParameterKind, Start};
use crate::workflows::plan::{
    Ask, Choice, Each, End, Ending, Fork, Plan, PlanStep, Source, Target, Transition, WORKERS_MAX,
};
use crate::workflows::returns::{RETURNS, Returns, Shape, pointer};
use crate::workflows::templates::implement_review;
use crate::workflows::triggers::schedule_of;
use crate::workflows::workspace::changes::REVISION;

/// The format this version of tern reads.
pub const FORMAT: u64 = 1;

/// How long a definition may be, in bytes of its JSON, which keeps every prompt in it under the
/// 120,000 UTF-16 units a message can have.
const SIZE_LIMIT: usize = 100 * 1024;
const STEPS_LIMIT: usize = 50;
const NAME_LIMIT: usize = 40;
const TITLE_LIMIT: usize = 200;
/// How long the words a start gives an input may be, in UTF-16 units.
const TEXT_LIMIT: usize = 20_000;
const TIMEOUT_LIMIT: u32 = 24 * 60;

/// The modes an agent can work in, and whether it can send something where others see it without
/// anyone being asked.
const ACCESS: [(&str, bool); 4] = [
    ("approval-required", false),
    ("auto-accept-edits", false),
    ("auto", true),
    ("full-access", true),
];

/// What a step that works through a list names as the worktree of each of its agents.
const OWN: &str = "own";

const UNANSWERED: &str = "The question ended without a decision.";
const UNCONFIRMED: &str = "The pull request was not confirmed, so nothing was published.";

/// How long a step waits for a pull request when it does not say: a day, and at most 30.
const WAIT_MINUTES: u32 = 24 * 60;
const WAIT_LIMIT: u32 = 30 * 24 * 60;

/// A definition that a run could follow.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// The whole of it as it was written.
    pub content: Value,
    /// Names exactly this content ([`hash`]).
    pub hash: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub starts: Vec<Start>,
    /// When it says a schedule could start it. It starts nothing: a person saves the schedule.
    pub schedule: Option<Value>,
    /// The input that GitHub fills in with an issue or a pull request, when one may start it.
    pub github: Option<String>,
    pub parameters: Vec<Parameter>,
    /// The plan of a run that was given every input.
    pub plan: Plan,
}

/// What names a definition's `content`, however its keys are ordered and its text is laid out.
pub fn hash(content: &Value) -> String {
    digest(&sorted(content).to_string())
}

/// What names `text`, such as that of a file that holds no definition.
pub(super) fn digest(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(name, _)| *name);
            let fields = fields.into_iter();
            Value::Object(
                fields
                    .map(|(name, value)| (name.clone(), sorted(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        value => value.clone(),
    }
}

/// Whether `name` can name a definition, and so its file on every system.
pub fn is_name(name: &str) -> bool {
    // Windows keeps these for devices, whatever follows the first dot.
    let device = ["con", "prn", "aux", "nul"].contains(&name)
        || ["com", "lpt"].iter().any(|port| {
            let number = name.strip_prefix(port);
            number.is_some_and(|number| number.len() == 1 && number != "0")
        });
    is_slug(name) && !device
}

/// Lowercase letters, digits and hyphens, not starting with a hyphen.
fn is_slug(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    (1..=NAME_LIMIT).contains(&text.len()) && !text.starts_with('-') && text.bytes().all(plain)
}

/// A letter, then letters, digits and what else `also` takes.
fn is_word(text: &str, also: fn(u8) -> bool) -> bool {
    text.len() <= NAME_LIMIT
        && text.starts_with(|first: char| first.is_ascii_alphabetic())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || also(byte))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(default)]
    on: Vec<Value>,
    #[serde(default)]
    inputs: Vec<Value>,
    #[serde(default)]
    roles: Vec<Value>,
    start: Value,
    steps: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum StartType {
    Manual,
    Schedule,
    Github,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartPart {
    r#type: StartType,
    schedule: Option<Value>,
    input: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum InputType {
    Project,
    Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InputPart {
    name: String,
    r#type: InputType,
    required: Option<bool>,
    max_length: Option<usize>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RolePart {
    name: String,
    /// The agent it has when a start names no other: a provider instance, a model and its options.
    agent: Option<Value>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct StepPart {
    id: String,
    /// The list it works through, one agent for each item.
    for_each: Option<From>,
    /// How many of them work at once.
    max: Option<u32>,
    agent: Option<Value>,
    ask: Option<Value>,
    r#do: Option<String>,
    with: Option<Value>,
    next: Option<Value>,
    /// Where a run goes on when no one confirms what the step would publish.
    unconfirmed: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AgentPart {
    role: String,
    access: String,
    prompt: String,
    worktree: Option<String>,
    base: Option<From>,
    #[serde(default)]
    quotes: Vec<Quote>,
    continues: Option<String>,
    timeout_minutes: Option<u32>,
    /// What its agent returns beside its words, as a JSON Schema.
    returns: Option<Value>,
    #[serde(default)]
    publishes: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    tag: String,
    from: From,
}

/// Where a value comes from: words the run was started with, what an earlier step produced, or the
/// item a step works on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct From {
    input: Option<String>,
    step: Option<String>,
    #[serde(default)]
    item: bool,
    /// All the step produced, or the whole item, without it.
    field: Option<String>,
    /// Only some of the paths here run the step.
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskPart {
    title: String,
    text: Option<Value>,
    choices: Vec<ChoicePart>,
    #[serde(default)]
    references: Vec<String>,
    unanswered: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChoicePart {
    value: String,
    description: Option<String>,
    #[serde(default)]
    require_reason: bool,
    /// The step that read the changes picking it approves.
    approves: Option<String>,
    next: Value,
}

/// One of tern's own operations, with what it is given.
enum Do {
    /// Reads what an agent's step changed in its worktree ([`builtin::CHANGES`]).
    Changes(ChangesPart),
    /// Says how a round of work, its changes and their review went ([`builtin::SUMMARIZE`]).
    Summarize(SummaryPart),
    /// Publishes a pull request ([`builtin::CREATE`]).
    PullRequest(Box<PullRequestPart>),
    /// Waits for what the operation it names does ([`builtin::CHECKS`], [`builtin::REVIEW`]).
    Await(&'static str, AwaitPart),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangesPart {
    step: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryPart {
    work: String,
    changes: String,
    review: String,
    #[serde(default)]
    last: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PullRequestPart {
    /// The step that read the changes it has.
    changes: String,
    title: Value,
    body: Option<Value>,
    base: Option<Value>,
    /// Whether a new one is opened as a draft.
    #[serde(default)]
    draft: bool,
    #[serde(skip)]
    unconfirmed: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct AwaitPart {
    /// The step that published it.
    pull_request: String,
    timeout_minutes: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchPart {
    on: String,
    cases: Vec<CasePart>,
    otherwise: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CasePart {
    is: String,
    next: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForkPart {
    branches: Vec<String>,
    join: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndPart {
    end: EndType,
    detail: Option<String>,
    result: Option<From>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EndType {
    Completed,
    Stopped,
    Skipped,
}

enum Work {
    Agent(AgentPart),
    Ask(AskPart),
    Do(Do),
}

/// What a step reads in an output or an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Text,
    /// Text, or nothing.
    Maybe,
    /// All an agent's step produced, which is quoted as what the agent answered.
    Answer,
    /// Part of what an agent returned that is no text, which is quoted as JSON.
    Data,
    Other,
}

impl Holds {
    fn of(shape: &Shape) -> Self {
        match shape {
            Shape::Text { .. } => Self::Text,
            _ => Self::Data,
        }
    }
}

impl Work {
    /// The fields of its output that other steps may read.
    fn fields(&self) -> &'static [(&'static str, Holds)] {
        match self {
            Self::Agent(_) => &[("answer", Holds::Text), ("model", Holds::Text)],
            Self::Ask(_) => &[("reason", Holds::Maybe)],
            Self::Do(Do::Changes(_)) => &[
                ("patch", Holds::Text),
                ("branch", Holds::Text),
                ("baseRef", Holds::Text),
                ("baseCommit", Holds::Text),
                ("files", Holds::Other),
                ("added", Holds::Other),
                ("deleted", Holds::Other),
            ],
            Self::Do(Do::Summarize(_)) => &[
                ("result", Holds::Text),
                ("verification", Holds::Text),
                ("review", Holds::Text),
                ("text", Holds::Text),
            ],
            Self::Do(Do::PullRequest(_)) => &[
                ("result", Holds::Text),
                ("url", Holds::Text),
                ("number", Holds::Other),
                ("repository", Holds::Text),
                ("branch", Holds::Text),
                ("base", Holds::Text),
                ("commit", Holds::Text),
                ("title", Holds::Text),
            ],
            Self::Do(Do::Await(..)) => &[
                ("result", Holds::Text),
                ("text", Holds::Text),
                ("commit", Holds::Text),
                ("url", Holds::Text),
            ],
        }
    }
}

/// `value` as a part of a definition, which `what` names for a person.
fn part<T: DeserializeOwned>(what: &str, value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("{what} cannot be read: {error}."))
}

fn listed<T: DeserializeOwned>(what: &str, values: Vec<Value>) -> Result<Vec<T>, String> {
    let values = values.into_iter().enumerate();
    values
        .map(|(at, value)| part(&format!("{what} {}", at + 1), value))
        .collect()
}

fn said(text: Option<String>) -> Option<String> {
    let text = text.map(|text| text.trim().to_owned());
    text.filter(|text| !text.is_empty())
}

/// The definition `content` is. `Err` says what is wrong with it, for whoever wrote it.
pub fn read(content: Value) -> Result<Definition, String> {
    let format = &content["format"];
    if format.as_u64() != Some(FORMAT) {
        return Err(match format.as_u64() {
            Some(newer) if newer > FORMAT => format!(
                "it is in format {newer}, and this version of tern reads format {FORMAT}. Update \
                 tern to use it."
            ),
            _ => format!("it needs \"format\": {FORMAT}, which says how to read the rest."),
        });
    }
    let size = content.to_string().len();
    if size > SIZE_LIMIT {
        return Err(format!(
            "it is {size} bytes long, and can have at most {SIZE_LIMIT}."
        ));
    }
    if let Some(text) = hiding(&content) {
        let hidden = text.chars().find(|&letter| is_hidden(letter));
        return Err(format!(
            "it has the character {:?}, which no one reading it would see. Write the text without \
             it.",
            hidden.unwrap_or_default()
        ));
    }
    let mut rest = content.clone();
    if let Some(rest) = rest.as_object_mut() {
        rest.shift_remove("format");
    }
    let document: Document = part("it", rest)?;
    if !is_name(&document.name) {
        return Err(format!(
            "{:?} cannot name it. A name has at most {NAME_LIMIT} lowercase letters, digits and \
             hyphens, and is no name that Windows keeps for a device.",
            document.name
        ));
    }
    let title = said(document.title);
    let longer = |title: &String| title.chars().count() > TITLE_LIMIT;
    if title.as_ref().is_some_and(longer) {
        return Err(format!(
            "its title is longer than {TITLE_LIMIT} characters."
        ));
    }
    let (starts, schedule, github) = starts(document.on)?;
    let inputs: Vec<InputPart> = listed("input", document.inputs)?;
    let roles: Vec<RolePart> = listed("role", document.roles)?;
    let parameters = parameters(inputs, roles)?;
    let is_text = |has: &Parameter| matches!(has.kind, ParameterKind::Text { .. });
    if let Some(input) = &github
        && !parameters
            .iter()
            .any(|has| has.name == *input && is_text(has))
    {
        return Err(format!(
            "its trigger of type github names the input {input:?}, which is no input of type text."
        ));
    }
    if document.steps.len() > STEPS_LIMIT {
        return Err(format!("it has more than {STEPS_LIMIT} steps."));
    }
    let steps = steps(document.steps)?;
    let compiler = Compiler {
        parameters: &parameters,
        steps: steps.iter().map(|step| (step.id.as_str(), step)).collect(),
    };
    let start = compiler.target("its start", document.start)?;
    let steps = steps.iter().map(|step| compiler.step(step));
    let steps: Vec<Vec<PlanStep>> = steps.collect::<Result<_, _>>()?;
    let plan = Plan::new(start, steps.concat());
    plan.validate().map_err(|error| format!("{error}."))?;
    Ok(Definition {
        hash: hash(&content),
        content,
        name: document.name,
        title,
        description: said(document.description),
        starts,
        schedule,
        github,
        parameters,
        plan,
    })
}

/// A text in `value` with something in it that a person would not see.
fn hiding(value: &Value) -> Option<&str> {
    let hides = |text: &&str| text.contains(is_hidden);
    match value {
        Value::String(text) => Some(text.as_str()).filter(hides),
        Value::Array(items) => items.iter().find_map(hiding),
        Value::Object(fields) => fields
            .iter()
            .find_map(|(name, value)| Some(name.as_str()).filter(hides).or_else(|| hiding(value))),
        _ => None,
    }
}

/// What starts a definition's runs, the schedule it names, and the input GitHub fills in.
type Starts = (Vec<Start>, Option<Value>, Option<String>);

/// What may start it. A person starts one that does not say.
fn starts(on: Vec<Value>) -> Result<Starts, String> {
    let (mut starts, mut suggested, mut filled) = (Vec::new(), None, None);
    for part in listed::<StartPart>("trigger", on)? {
        let start = match part.r#type {
            StartType::Manual => Start::Manual,
            StartType::Schedule => Start::Schedule,
            StartType::Github => Start::Github,
        };
        if starts.contains(&start) {
            return Err("its \"on\" names one trigger twice.".to_owned());
        }
        starts.push(start);
        if (start == Start::Github) != part.input.is_some() {
            return Err(
                "a trigger of type github needs an \"input\", the name of the one its issue or pull \
                 request goes in, and no other has one."
                    .to_owned(),
            );
        }
        filled = filled.or(part.input);
        if let Some(schedule) = part.schedule {
            if start != Start::Schedule {
                return Err("only a trigger of type schedule has a schedule.".to_owned());
            }
            let schedule = schedule_of(&schedule).ok_or(
                "its schedule is neither an interval of a minute to a year nor a time of day.",
            )?;
            suggested = Some(schedule);
        }
    }
    if starts.is_empty() {
        starts.push(Start::Manual);
    }
    Ok((starts, suggested, filled))
}

/// The inputs a start gives, the roles' agents last: one left out can be the project's own model,
/// so the project comes first.
fn parameters(inputs: Vec<InputPart>, roles: Vec<RolePart>) -> Result<Vec<Parameter>, String> {
    let mut parameters: Vec<Parameter> = Vec::new();
    for input in inputs {
        let (name, required) = (&input.name, input.required.unwrap_or(true));
        let kind = match input.r#type {
            InputType::Text => {
                let limit = input.max_length.unwrap_or(TEXT_LIMIT);
                if !(1..=TEXT_LIMIT).contains(&limit) {
                    return Err(format!(
                        "the input {name} has a maxLength out of 1 to {TEXT_LIMIT}."
                    ));
                }
                ParameterKind::Text { limit }
            }
            InputType::Project if input.max_length.is_some() || !required => {
                return Err(format!(
                    "the input {name} is a project, which has no maxLength and is always required."
                ));
            }
            InputType::Project => ParameterKind::Project,
        };
        parameters.push(Parameter {
            name: Cow::Owned(input.name),
            kind,
            required,
            default: None,
            description: said(input.description),
        });
    }
    let projects = parameters
        .iter()
        .filter(|has| has.kind == ParameterKind::Project);
    if projects.count() > 1 {
        return Err("it has more than one input of type project.".to_owned());
    }
    parameters.sort_by_key(|has| has.kind != ParameterKind::Project);
    for role in roles {
        let default = role.agent.map(|agent| {
            model_selection(Some(&agent)).map_err(|_| {
                format!(
                    "the agent of the role {} is not an instanceId and a model, with or without \
                     options.",
                    role.name
                )
            })
        });
        let default = default.transpose()?;
        parameters.push(Parameter {
            name: Cow::Owned(role.name),
            kind: match default {
                Some(_) => ParameterKind::Model,
                None => ParameterKind::ProjectModel,
            },
            required: true,
            default,
            description: said(role.description),
        });
    }
    let mut names = HashSet::new();
    for Parameter { name, .. } in &parameters {
        if !is_word(name, |_| false) {
            return Err(format!(
                "{name:?} cannot name an input or a role. A name is a letter and then letters and \
                 digits, at most {NAME_LIMIT} in all."
            ));
        }
        if !names.insert(name) {
            return Err(format!("two of its inputs and roles are named {name}."));
        }
    }
    Ok(parameters)
}

struct Step {
    id: String,
    work: Work,
    /// What its agent returns.
    returns: Option<Returns>,
    list: Option<List>,
    next: Option<Value>,
}

/// The list a step works through.
struct List {
    from: From,
    at_once: Option<u32>,
}

impl Step {
    /// The shape of the field `name` when that is what the step's agent returns, or a part of it.
    fn returned(&self, name: &str) -> Option<Result<&Shape, String>> {
        let path = returned_path(name)?;
        Some(self.returns.as_ref()?.shape().at(path))
    }

    /// Where the field `name` of what the step produces is, and what it holds. `Err` says why no
    /// step can read it.
    fn field(&self, name: &str) -> Result<(String, Holds), String> {
        let many = self.list.is_some();
        // Of a step with an agent for each item, that is a list of what each returned.
        if let Some(shape) = self.returned(name).filter(|_| !many || name == RETURNS) {
            let held = if many { Holds::Data } else { Holds::of(shape?) };
            let path = returned_path(name).unwrap_or_default();
            return Ok((format!("/{RETURNS}{}", pointer(path)), held));
        }
        let fields = if many { &[] } else { self.work.fields() };
        if let Some((_, holds)) = fields.iter().find(|(known, _)| *known == name) {
            return Ok((format!("/{name}"), *holds));
        }
        let mut known: Vec<&str> = fields.iter().map(|(name, _)| *name).collect();
        known.extend(self.returns.as_ref().map(|_| RETURNS));
        Err(match known.is_empty() {
            true => "it has none".to_owned(),
            false => format!("it has {}", known.join(", ")),
        })
    }
}

/// Where in what an agent returned the field `name` is, when it is one of those.
fn returned_path(name: &str) -> Option<&str> {
    match name.strip_prefix(RETURNS)? {
        "" => Some(""),
        rest => rest.strip_prefix('.'),
    }
}

fn steps(steps: Vec<Value>) -> Result<Vec<Step>, String> {
    let mut read: Vec<Step> = Vec::new();
    for (at, value) in steps.into_iter().enumerate() {
        // Whoever wrote it finds a step by its id sooner than by its place.
        let what = match value["id"].as_str() {
            Some(id) if is_slug(id) => format!("step {id}"),
            _ => format!("step {}", at + 1),
        };
        let step: StepPart = part(&what, value)?;
        if !is_slug(&step.id) {
            return Err(format!(
                "{what} has the id {:?}. An id has at most {NAME_LIMIT} lowercase letters, digits \
                 and hyphens.",
                step.id
            ));
        }
        // The rest is checked by looking steps up by their ids.
        if read.iter().any(|known| known.id == step.id) {
            return Err(format!("two steps have the id {}.", step.id));
        }
        if step.with.is_some() && step.r#do.is_none() {
            return Err(format!(
                "{what} has \"with\", which goes with \"do\" alone."
            ));
        }
        let list = match (step.for_each, step.max) {
            (None, Some(_)) => {
                return Err(format!(
                    "{what} has \"max\", which goes with \"forEach\" alone."
                ));
            }
            (Some(_), _) if step.agent.is_none() => {
                return Err(format!(
                    "{what} has \"forEach\", which goes with \"agent\" alone."
                ));
            }
            (Some(_), Some(max)) if !(1..=WORKERS_MAX).contains(&max) => {
                return Err(format!("{what} has a max out of 1 to {WORKERS_MAX}."));
            }
            (from, at_once) => from.map(|from| List { from, at_once }),
        };
        if step.unconfirmed.is_some() && step.r#do.as_deref() != Some(builtin::CREATE) {
            return Err(format!(
                "{what} has \"unconfirmed\", which goes with \"do\": \"{}\" alone.",
                builtin::CREATE
            ));
        }
        let mut work = match (step.agent, step.ask, step.r#do) {
            (Some(agent), None, None) => Work::Agent(part(&what, agent)?),
            (None, Some(ask), None) => Work::Ask(part(&what, ask)?),
            (None, None, Some(name)) => Work::Do(operation(&what, &name, step.with)?),
            _ => {
                return Err(format!(
                    "{what} needs exactly one of \"agent\", \"ask\" and \"do\"."
                ));
            }
        };
        let returns = match &mut work {
            Work::Agent(agent) => agent.returns.take(),
            Work::Do(Do::PullRequest(pull)) => {
                pull.unconfirmed = step.unconfirmed;
                None
            }
            _ => None,
        };
        let returns = returns.map(|schema| Returns::read(&schema)).transpose();
        read.push(Step {
            id: step.id,
            work,
            returns: returns.map_err(|why| format!("{what} cannot return that: {why}."))?,
            list,
            next: step.next,
        });
    }
    Ok(read)
}

fn operation(what: &str, name: &str, with: Option<Value>) -> Result<Do, String> {
    let with = with.unwrap_or_else(|| json!({}));
    match name {
        builtin::CHANGES => part(what, with).map(Do::Changes),
        builtin::SUMMARIZE => part(what, with).map(Do::Summarize),
        builtin::CREATE => part(what, with).map(|with| Do::PullRequest(Box::new(with))),
        builtin::CHECKS => part(what, with).map(|with| Do::Await(builtin::CHECKS, with)),
        builtin::REVIEW => part(what, with).map(|with| Do::Await(builtin::REVIEW, with)),
        _ => Err(format!(
            "{what} does {name:?}, which is none of tern's operations: {}. A definition runs no \
             command and no script.",
            [
                builtin::CHANGES,
                builtin::SUMMARIZE,
                builtin::CREATE,
                builtin::CHECKS,
                builtin::REVIEW
            ]
            .join(", ")
        )),
    }
}

/// Runs `step` after `of`, once.
fn after(step: PlanStep, of: &str) -> PlanStep {
    if step.after.iter().any(|known| known == of) {
        step
    } else {
        step.after(of)
    }
}

struct Compiler<'a> {
    parameters: &'a [Parameter],
    steps: HashMap<&'a str, &'a Step>,
}

impl Compiler<'_> {
    /// The step of the plan that `step` is, or those it stands for.
    fn step(&self, step: &Step) -> Result<Vec<PlanStep>, String> {
        let (id, what) = (&step.id, format!("step {}", step.id));
        let next = match &step.next {
            Some(next) => self.transition(&what, step, next.clone())?,
            None => Transition::To(Target::End(End::new(Ending::Completed))),
        };
        match &step.work {
            Work::Ask(_) if step.next.is_some() => Err(format!(
                "{what} is a question, which goes on by its choices and has no \"next\"."
            )),
            Work::Ask(ask) => self.ask(id, &what, ask).map(|ask| vec![ask]),
            Work::Agent(agent) => Ok(vec![self.agent(step, &what, agent)?.then(next)]),
            Work::Do(Do::PullRequest(pull)) => self.pull_request(id, &what, pull, next),
            Work::Do(does) => Ok(vec![self.does(id, &what, does)?.then(next)]),
        }
    }

    fn agent(&self, of: &Step, what: &str, agent: &AgentPart) -> Result<PlanStep, String> {
        let list = of.list.as_ref().map(|list| self.list(what, list, agent));
        let (each, items) = list.transpose()?.unzip();
        let kind = |kind: ParameterKind| self.parameters.iter().find(|has| has.kind == kind);
        let project = kind(ParameterKind::Project).ok_or_else(|| {
            format!("{what} has an agent work, so the workflow needs an input of type project.")
        })?;
        let role = self.parameters.iter().find(|has| has.name == agent.role);
        if !role.is_some_and(|role| is_role(role.kind)) {
            return Err(format!(
                "{what} is for the role {:?}, which the definition does not have.",
                agent.role
            ));
        }
        let access = ACCESS.iter().find(|(mode, _)| *mode == agent.access);
        let Some((_, unasked)) = access else {
            return Err(format!(
                "{what} has the access {:?}, which is none of {}.",
                agent.access,
                ACCESS.map(|(mode, _)| mode).join(", ")
            ));
        };
        if agent.prompt.trim().is_empty() {
            return Err(format!("{what} asks its agent nothing."));
        }
        let minutes = agent.timeout_minutes;
        if minutes.is_some_and(|minutes| !(1..=TIMEOUT_LIMIT).contains(&minutes)) {
            return Err(format!(
                "{what} has a timeoutMinutes out of 1 to {TIMEOUT_LIMIT}."
            ));
        }
        let base = match &agent.base {
            Some(_) if agent.worktree.is_none() => {
                return Err(format!("{what} has a base without a worktree."));
            }
            Some(From { step: Some(_), .. }) => {
                return Err(format!(
                    "{what} takes its base from a step, not from an input."
                ));
            }
            Some(from) => Some(self.source(what, from)?.0),
            None => None,
        };
        let worktree = agent.worktree.clone();
        let mut step = AgentStep {
            project_id: Source::input(&format!("/{}", project.name)),
            model_selection: Source::input(&format!("/{}", agent.role)),
            runtime_mode: Source::Value(json!(agent.access)),
            interaction_mode: Source::Value(json!("default")),
            prompt: Source::Value(json!(agent.prompt)),
            timeout_minutes: minutes.map(|minutes| Source::Value(json!(minutes))),
            worktree: worktree.map(|name| StepWorktree { name, base }),
        }
        .plan(&of.id);
        if let Some(each) = each {
            // The plan names one for each agent instead.
            step.worktree = None;
            step = step.each(each);
        }
        if let Some(of) = &agent.continues {
            let earlier = self.earlier(what, of)?;
            let same = matches!(&earlier.work, Work::Agent(earlier) if
                (&earlier.role, &earlier.access, &earlier.worktree)
                    == (&agent.role, &agent.access, &agent.worktree));
            if !same || earlier.list.is_some() {
                return Err(format!(
                    "{what} continues step {of}, which is not one agent's of the same role, access \
                     and worktree."
                ));
            }
            step = continuing(step, of);
        }
        let mut tags = HashSet::new();
        for Quote { tag, from } in &agent.quotes {
            if !tags.insert(tag) {
                return Err(format!("{what} quotes two things in the tag {tag}."));
            }
            if !is_word(tag, |byte| byte == b'_') {
                return Err(format!(
                    "{what} quotes in the tag {tag:?}. A tag is a letter and then letters, digits \
                     and underscores."
                ));
            }
            let (source, holds) = match from.item {
                true => item(what, from, items)?,
                false => self.source(what, from)?,
            };
            step = match holds {
                Holds::Other => {
                    return Err(format!("{what} quotes in the tag {tag} what is no text."));
                }
                Holds::Data => quoting_data(step, tag, source),
                Holds::Text | Holds::Maybe | Holds::Answer => quoting(step, tag, source),
            };
        }
        if let Some(returns) = &of.returns {
            step = returning(step, returns);
        }
        step.publishes = *unasked || agent.publishes;
        Ok(step)
    }

    /// The list the step `what` works through with one `agent` for each item, and the shape of its
    /// items.
    fn list(&self, what: &str, list: &List, agent: &AgentPart) -> Result<(Each, &Shape), String> {
        let From {
            input: None,
            step: Some(step),
            item: false,
            field: Some(field),
            optional: false,
        } = &list.from
        else {
            return Err(format!(
                "{what} works through something that is not \
                 {{\"step\": …, \"field\": \"{RETURNS}.…\"}}, a list an earlier agent returns."
            ));
        };
        let earlier = self.earlier(what, step)?;
        let shape = earlier.returned(field).filter(|_| earlier.list.is_none());
        let Some(shape) = shape else {
            return Err(format!(
                "{what} works through {field:?} of step {step}, which is in no \"{RETURNS}\" that \
                 one agent has."
            ));
        };
        let unfit = |why: &str| format!("{what} works through {field:?} of step {step}, {why}.");
        let shape = shape.map_err(|why| unfit(&format!("where {why}")))?;
        let Shape::List { items, most, .. } = shape else {
            return Err(unfit(&format!("which is {shape} and not a list")));
        };
        let most = most.and_then(|most| u32::try_from(most).ok());
        let most = most.filter(|most| (1..=WORKERS_MAX).contains(most));
        let most = most.ok_or_else(|| {
            unfit(&format!(
                "which needs a maxItems of 1 to {WORKERS_MAX}, for whoever approves it to know how \
                 many agents can start"
            ))
        })?;
        let own_worktrees = match agent.worktree.as_deref() {
            None => false,
            Some(OWN) => true,
            Some(shared) => {
                return Err(format!(
                    "{what} has agents work side by side in the worktree {shared}. Give each one \
                     to itself with \"worktree\": \"{OWN}\"."
                ));
            }
        };
        if agent.continues.is_some() {
            return Err(format!(
                "{what} has an agent for each item, so it cannot go on in the thread of one."
            ));
        }
        if !agent.quotes.iter().any(|quote| quote.from.item) {
            return Err(format!(
                "{what} does not tell its agents which item is theirs. Quote it with \
                 {{\"item\": true}}."
            ));
        }
        let path = returned_path(field).unwrap_or_default();
        let each = Each {
            step: step.clone(),
            pointer: format!("/{RETURNS}{}", pointer(path)),
            most,
            at_once: list.at_once,
            own_worktrees,
            workers: None,
        };
        Ok((each, items))
    }

    fn pull_request(
        &self,
        id: &str,
        what: &str,
        pull: &PullRequestPart,
        next: Transition,
    ) -> Result<Vec<PlanStep>, String> {
        self.one_worktree(what, &pull.changes)?;
        let words = |words: &Option<Value>| match words {
            Some(words) => self.words(what, words),
            None => Ok(None),
        };
        let Some(title) = self.words(what, &pull.title)? else {
            return Err(format!("{what} has no title for the pull request."));
        };
        let unconfirmed = match &pull.unconfirmed {
            Some(next) => self.target(what, next.clone())?,
            None => Target::End(End::new(Ending::Stopped).detail(UNCONFIRMED)),
        };
        let words = [
            ("title", Some(title)),
            ("body", words(&pull.body)?),
            ("base", words(&pull.base)?),
        ];
        let steps = builtin::pull_request(id, &pull.changes, words, pull.draft, next, unconfirmed);
        Ok(steps.into())
    }

    fn does(&self, id: &str, what: &str, does: &Do) -> Result<PlanStep, String> {
        match does {
            Do::PullRequest(_) => Err(format!("{what} stands for more than one step.")),
            Do::Await(operation, part) => {
                let of = &part.pull_request;
                if !matches!(self.earlier(what, of)?.work, Work::Do(Do::PullRequest(_))) {
                    return Err(format!(
                        "{what} waits for the pull request of step {of}, which does not do {}.",
                        builtin::CREATE
                    ));
                }
                let minutes = part.timeout_minutes.unwrap_or(WAIT_MINUTES);
                if !(1..=WAIT_LIMIT).contains(&minutes) {
                    return Err(format!(
                        "{what} has a timeoutMinutes out of 1 to {WAIT_LIMIT}."
                    ));
                }
                Ok(builtin::awaiting(id, operation, of, minutes))
            }
            Do::Changes(ChangesPart { step }) => match self.earlier(what, step)? {
                Step {
                    work:
                        Work::Agent(AgentPart {
                            worktree: Some(worktree),
                            ..
                        }),
                    list,
                    ..
                } => Ok(match list {
                    Some(_) => builtin::changes_of_workers(id, step),
                    None => builtin::changes(id, worktree).after(step),
                }),
                _ => Err(format!(
                    "{what} reads what step {step} changed, which is not an agent's with a \
                     worktree."
                )),
            },
            Do::Summarize(SummaryPart {
                work,
                changes,
                review,
                last,
            }) => {
                for (step, is_review) in [(work, false), (review, true)] {
                    let earlier = self.earlier(what, step)?;
                    if !matches!(earlier.work, Work::Agent(_)) || earlier.list.is_some() {
                        return Err(format!(
                            "{what} needs one agent's step as its work and as its review, which \
                             step {step} is not."
                        ));
                    }
                    if let Some(returns) = &earlier.returns {
                        implement_review::concludes(returns, is_review).map_err(|why| {
                            format!("{what} cannot read how step {step} went: {why}.")
                        })?;
                    }
                }
                self.one_worktree(what, changes)?;
                Ok(implement_review::summing(
                    id,
                    [work, changes, review],
                    *last,
                ))
            }
        }
    }

    fn ask(&self, id: &str, what: &str, ask: &AskPart) -> Result<PlanStep, String> {
        if ask.title.trim().is_empty() {
            return Err(format!("{what} has no title to ask."));
        }
        let mut choices = Vec::new();
        let mut leads = Vec::new();
        let mut read = ask.references.clone();
        for part in &ask.choices {
            let mut choice = Choice::new(&part.value);
            choice.description.clone_from(&part.description);
            choice.require_reason = part.require_reason;
            if let Some(changes) = &part.approves {
                self.one_worktree(what, changes)?;
                choice = choice.approves(Source::output(changes, &format!("/{REVISION}")));
                read.push(changes.clone());
            }
            choices.push(choice);
            leads.push((part.value.as_str(), self.target(what, part.next.clone())?));
        }
        let mut question = Ask::new(Source::Value(json!(ask.title)), choices);
        question.references.clone_from(&ask.references);
        question.text = match &ask.text {
            Some(text) => self.words(what, text)?,
            None => None,
        };
        if let Some(Source::Output { step, .. }) = &question.text {
            read.push(step.clone());
        }
        let unanswered = match &ask.unanswered {
            Some(next) => self.target(what, next.clone())?,
            None => Target::End(End::new(Ending::Stopped).detail(UNANSWERED)),
        };
        let step = PlanStep::ask(id, question).then(Transition::choices(leads, unanswered));
        Ok(read.iter().fold(step, |step, of| after(step, of)))
    }

    /// Fixed words, or where the words an input or an earlier step has are. `None` for no words.
    fn words(&self, what: &str, words: &Value) -> Result<Option<Source>, String> {
        if let Value::String(fixed) = words {
            return Ok((!fixed.trim().is_empty()).then(|| Source::Value(words.clone())));
        }
        let from: From = part(what, words.clone())?;
        let (source, holds) = self.source(what, &from)?;
        if holds != Holds::Text || from.optional {
            return Err(format!(
                "{what} shows what is not always text. Name a field that is, such as the answer of \
                 an agent's step."
            ));
        }
        Ok(Some(source))
    }

    fn earlier(&self, what: &str, step: &str) -> Result<&Step, String> {
        let found = self.steps.get(step).copied();
        found.ok_or_else(|| format!("{what} names step {step}, which the definition lacks."))
    }

    /// Whether the step reads what several agents changed, each in a worktree of its own.
    fn reads_many(&self, step: &Step) -> bool {
        let Work::Do(Do::Changes(ChangesPart { step })) = &step.work else {
            return false;
        };
        let by = self.steps.get(step.as_str());
        by.is_some_and(|by| by.list.is_some())
    }

    /// Checks that the step `changes` reads what was changed in one worktree.
    fn one_worktree(&self, what: &str, changes: &str) -> Result<(), String> {
        let read = self.earlier(what, changes)?;
        if !matches!(read.work, Work::Do(Do::Changes(_))) {
            return Err(format!(
                "{what} takes step {changes} for one that read changes, but it does not do {}.",
                builtin::CHANGES
            ));
        }
        if self.reads_many(read) {
            return Err(format!(
                "{what} takes what step {changes} read for the changes in one worktree, but each \
                 agent before it has its own. Have an agent merge them first."
            ));
        }
        Ok(())
    }

    /// Where the field `name` of what the step produces is, and what it holds. `Err` says why no
    /// step can read it, as a clause.
    fn field(&self, step: &Step, name: &str) -> Result<(String, Holds), String> {
        // The changes in several worktrees are on no one branch and from no one commit.
        let together = ["patch", "files", "added", "deleted"];
        if self.reads_many(step) && !together.contains(&name) {
            return Err(format!("it has {}", together.join(", ")));
        }
        step.field(name)
    }

    /// Where `from` reads, and what that holds.
    fn source(&self, what: &str, from: &From) -> Result<(Source, Holds), String> {
        match from {
            From {
                input: Some(name),
                step: None,
                item: false,
                field: None,
                optional: false,
            } => {
                let input = self.parameters.iter().find(|has| has.name == *name);
                match input.map(|input| input.kind) {
                    Some(ParameterKind::Text { .. }) => {
                        Ok((Source::input(&format!("/{name}")), Holds::Text))
                    }
                    _ => Err(format!(
                        "{what} reads the input {name:?}, which is no input of type text."
                    )),
                }
            }
            From {
                input: None,
                step: Some(step),
                item: false,
                field,
                optional,
            } => {
                let earlier = self.earlier(what, step)?;
                let (pointer, holds) = match field {
                    None if matches!(earlier.work, Work::Agent(_)) => {
                        (String::new(), Holds::Answer)
                    }
                    None => (String::new(), Holds::Other),
                    Some(field) => self.field(earlier, field).map_err(|why| {
                        format!("{what} cannot read the field {field:?} of step {step}: {why}.")
                    })?,
                };
                let source = match optional {
                    true => Source::maybe(step, &pointer),
                    false => Source::output(step, &pointer),
                };
                Ok((source, holds))
            }
            _ => Err(format!(
                "{what} reads something that is neither {{\"input\": …}} nor {{\"step\": …}}. A \
                 step can have a \"field\" and be \"optional\", and only an agent's quotes can have \
                 an \"item\"."
            )),
        }
    }

    fn transition(&self, what: &str, step: &Step, next: Value) -> Result<Transition, String> {
        if next.get("on").is_none() {
            return self.target(what, next).map(Transition::To);
        }
        let branch: BranchPart = part(what, next)?;
        let text = match self.field(step, &branch.on) {
            Ok((on, Holds::Text)) => Ok(on),
            Ok(_) => Err(String::new()),
            Err(why) => Err(format!(": {why}")),
        };
        let on = text.map_err(|why| {
            format!(
                "{what} goes on by its field {:?}, which is no text it always has{why}.",
                branch.on
            )
        })?;
        if let Some(Ok(Shape::Text { one_of, .. })) = step.returned(&branch.on)
            && let Some(other) = branch.cases.iter().find(|case| !one_of.contains(&case.is))
            && !one_of.is_empty()
        {
            return Err(format!(
                "{what} goes on by {:?} where it is {:?}, which it never is. It is {}.",
                branch.on,
                other.is,
                one_of.join(" or ")
            ));
        }
        let cases = branch.cases.into_iter();
        let cases = cases.map(|case| Ok((json!(case.is), self.target(what, case.next)?)));
        Ok(Transition::Branch {
            on,
            cases: cases.collect::<Result<_, String>>()?,
            otherwise: self.target(what, branch.otherwise)?,
        })
    }

    /// What leads to `step` leads to the first of those it stands for.
    fn first_of(&self, step: String) -> String {
        match self.steps.get(step.as_str()).map(|step| &step.work) {
            Some(Work::Do(Do::PullRequest(_))) => builtin::first_of_pull_request(&step),
            _ => step,
        }
    }

    /// A step by its id, branches that join, or how the run ends.
    fn target(&self, what: &str, target: Value) -> Result<Target, String> {
        if let Value::String(step) = target {
            return Ok(Target::Step(self.first_of(step)));
        }
        if target.get("branches").is_some() {
            let ForkPart { branches, join } = part(what, target)?;
            let branches = branches.into_iter().map(|step| self.first_of(step));
            return Ok(Target::Fork(Fork {
                branches: branches.collect(),
                join: self.first_of(join),
            }));
        }
        if target.get("end").is_none() {
            return Err(format!(
                "{what} leads to {target}, which is neither the id of a step, \
                 {{\"branches\": …, \"join\": …}} nor {{\"end\": …}}."
            ));
        }
        let EndPart {
            end,
            detail,
            result,
        } = part(what, target)?;
        let mut end = End::new(match end {
            EndType::Completed => Ending::Completed,
            EndType::Stopped => Ending::Stopped,
            EndType::Skipped => Ending::Skipped,
        });
        end.detail = said(detail);
        if result.as_ref().is_some_and(|from| from.step.is_none()) {
            return Err(format!(
                "{what} ends the run with a result that is not from a step."
            ));
        }
        let result = result.map(|from| self.source(what, &from));
        end.result = result.transpose()?.map(|(source, _)| source);
        Ok(Target::End(end))
    }
}

/// Where `from` is in the item a step works on, of a list of `items`, and what it holds.
fn item(what: &str, from: &From, items: Option<&Shape>) -> Result<(Source, Holds), String> {
    if from.input.is_some() || from.step.is_some() || from.optional {
        return Err(format!(
            "{what} reads an \"item\", which has a \"field\" and nothing else beside it."
        ));
    }
    let items = items.ok_or_else(|| {
        format!("{what} reads an \"item\", but has no \"forEach\" with a list of them.")
    })?;
    let field = from.field.as_deref().unwrap_or_default();
    let shape = items
        .at(field)
        .map_err(|why| format!("{what} cannot read {field:?} of its item: {why}."))?;
    Ok((Source::Item(pointer(field)), Holds::of(shape)))
}

fn is_role(kind: ParameterKind) -> bool {
    matches!(kind, ParameterKind::Model | ParameterKind::ProjectModel)
}

/// What a start gives when it leaves everything out: the agents of the roles that have one.
pub(super) fn defaults(parameters: &[Parameter]) -> Value {
    let defaults = parameters.iter().filter_map(|has| {
        let default = has.default.clone()?;
        Some((has.name.clone().into_owned(), default))
    });
    Value::Object(defaults.collect::<Map<_, _>>())
}

/// The `plan` of a run started with `input`, without what reads an input the start left out.
/// `Err` when that is one the definition requires.
pub(super) fn given(plan: &Plan, parameters: &[Parameter], input: &Value) -> Result<Plan, String> {
    let left_out = |name: &str| input[name].is_null();
    let missing = |has: &&Parameter| has.required && left_out(&has.name);
    if let Some(missing) = parameters.iter().find(missing) {
        return Err(format!("the input {} is missing.", missing.name));
    }
    let reads = |source: &Source| match source {
        Source::Input(pointer) => !left_out(pointer.trim_start_matches('/')),
        _ => true,
    };
    let mut plan = plan.clone();
    for step in &mut plan.steps {
        // A question always has its choices, so only what it shows can be left out.
        if let Some(ask) = &mut step.ask {
            ask.text = ask.text.take().filter(reads);
        }
        step.inputs.retain(|input| reads(&input.from));
    }
    Ok(plan)
}

#[cfg(test)]
#[path = "format_tests.rs"]
mod tests;
