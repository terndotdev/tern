//! What an agent step returns beside its words: one JSON object of the shape its workflow declares,
//! so the steps after it read fields that are surely there instead of a line in a text.
//!
//! - The shape is written in a part of JSON Schema ([`Returns::read`]). A keyword tern does not
//!   check is refused, so nobody relies on one that does nothing.
//! - Whatever provider runs it, the agent ends its last message with the object
//!   ([`Returns::asked`]).
//! - An answer without it, or with one of another shape, is no answer ([`Returns::found`]): the
//!   step fails and says what is wrong, and nothing reads half of it.

use std::fmt;

use serde_json::Value;

use crate::plan::kind_of;

/// The field of an agent step's output with what the agent returned.
pub const RETURNS: &str = "returns";

/// How deep objects and lists can be in one another.
const DEPTH_LIMIT: usize = 8;
const NAME_LIMIT: usize = 40;

/// The shape of what a step returns, which is an object.
#[derive(Debug, Clone, PartialEq)]
pub struct Returns {
    /// As it was written, for the agent to read.
    schema: Value,
    shape: Shape,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Object(Vec<Field>),
    List {
        items: Box<Shape>,
        least: u64,
        most: Option<u64>,
    },
    Text {
        /// All it can be; empty for any text.
        one_of: Vec<String>,
        /// In characters.
        longest: Option<u64>,
    },
    Number,
    /// A number without a fraction.
    Integer,
    Boolean,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub required: bool,
    pub shape: Shape,
}

impl Returns {
    /// The shape `schema` describes. `Err` says what in it tern cannot check, as a clause.
    pub fn read(schema: &Value) -> Result<Self, String> {
        let shape = Shape::read(RETURNS, schema, 0)?;
        if !matches!(shape, Shape::Object(_)) {
            return Err(format!(
                "{RETURNS} is {shape}, not an object with the fields the step returns"
            ));
        }
        Ok(Self {
            schema: schema.clone(),
            shape,
        })
    }

    /// The schema it was read from.
    pub fn schema(&self) -> &Value {
        &self.schema
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    /// What an agent is told of it, after its prompt.
    pub fn asked(&self) -> String {
        format!(
            "End your last message with a ```json block that holds your result as one JSON object. \
             tern reads that object and checks it against the JSON Schema below: every field in \
             \"required\" is there, a field you have nothing for is left out, and no other field \
             is added.\n\n```json\n{:#}\n```",
            self.schema
        )
    }

    /// What the agent returned at the end of its `answer`. `Err` says what is wrong with it, as a
    /// clause.
    pub fn found(&self, answer: &str) -> Result<Value, String> {
        let block = last_block(answer);
        let text = match &block {
            Some(block) => block,
            None if answer.trim_start().starts_with('{') => answer,
            None => return Err("its last message has no ```json block".to_owned()),
        };
        let value: Value = serde_json::from_str(text.trim())
            .map_err(|error| format!("the JSON in its last message cannot be read: {error}"))?;
        self.shape.check("", &value)?;
        Ok(value)
    }
}

impl Shape {
    fn read(at: &str, schema: &Value, depth: usize) -> Result<Self, String> {
        if depth > DEPTH_LIMIT {
            return Err(format!("{at} is more than {DEPTH_LIMIT} levels deep"));
        }
        let (kind, also): (_, &[&str]) = match schema["type"].as_str() {
            Some("object") => (
                "object",
                &["properties", "required", "additionalProperties"],
            ),
            Some("array") => ("array", &["items", "minItems", "maxItems"]),
            Some("string") => ("string", &["enum", "maxLength"]),
            Some(kind @ ("number" | "integer" | "boolean")) => (kind, &[]),
            _ => {
                return Err(format!(
                    "{at} needs a \"type\", which is object, array, string, number, integer or \
                     boolean"
                ));
            }
        };
        let known = |name: &str| ["type", "description"].contains(&name) || also.contains(&name);
        let names = schema.as_object().into_iter().flat_map(|has| has.keys());
        if let Some(other) = names.into_iter().find(|name| !known(name)) {
            return Err(format!(
                "{at} has {other:?}, which tern does not check for the type {kind}"
            ));
        }
        let has = |name: &str| schema.get(name);
        if has("description").is_some_and(|text| !text.is_string()) {
            return Err(format!("the description of {at} is no text"));
        }
        let count = |name: &str| match has(name) {
            None => Ok(None),
            Some(count) => match count.as_u64() {
                Some(count) => Ok(Some(count)),
                None => Err(format!("the {name} of {at} is no count")),
            },
        };
        Ok(match kind {
            "object" => Self::Object(fields(at, schema, depth)?),
            "array" => {
                let items = has("items").ok_or_else(|| format!("{at} does not say its items"))?;
                let items = Self::read(&format!("{at}[]"), items, depth + 1)?;
                let (least, most) = (count("minItems")?.unwrap_or_default(), count("maxItems")?);
                if most.is_some_and(|most| most < least) {
                    return Err(format!("{at} has a maxItems below its minItems"));
                }
                Self::List {
                    items: Box::new(items),
                    least,
                    most,
                }
            }
            "string" => Self::Text {
                one_of: match has("enum") {
                    None => Vec::new(),
                    Some(texts) => texts_in(texts)
                        .filter(|texts| !texts.is_empty())
                        .ok_or_else(|| format!("the enum of {at} is no list of different texts"))?,
                },
                longest: count("maxLength")?,
            },
            "number" => Self::Number,
            "integer" => Self::Integer,
            _ => Self::Boolean,
        })
    }

    /// The shape of what is at `path`, field names with dots between them, whatever is returned.
    /// All of it when the path is empty. `Err` says why nothing surely is there, as a clause.
    pub fn at(&self, path: &str) -> Result<&Self, String> {
        let mut shape = self;
        for name in path.split('.').filter(|_| !path.is_empty()) {
            let Self::Object(fields) = shape else {
                return Err(format!("there is no {name:?} in {shape}"));
            };
            let Some(field) = fields.iter().find(|field| field.name == name) else {
                let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
                return Err(format!(
                    "there is no {name:?} among its fields {}",
                    names.join(", ")
                ));
            };
            if !field.required {
                return Err(format!(
                    "{name:?} can be left out. Name it in \"required\" to read it"
                ));
            }
            shape = &field.shape;
        }
        Ok(shape)
    }

    /// Whether `value` has the shape. `Err` says what differs at which place from `at` on.
    fn check(&self, at: &str, value: &Value) -> Result<(), String> {
        let here = if at.is_empty() { "the object" } else { at };
        match (self, value) {
            (Self::Object(fields), Value::Object(given)) => {
                let inside = |name: &str| match at {
                    "" => name.to_owned(),
                    at => format!("{at}.{name}"),
                };
                for field in fields {
                    match given.get(&field.name) {
                        Some(value) => field.shape.check(&inside(&field.name), value)?,
                        None if field.required => {
                            return Err(format!("{} is missing", inside(&field.name)));
                        }
                        None => {}
                    }
                }
                let declared = |name: &str| fields.iter().any(|field| field.name == name);
                match given.keys().find(|name| !declared(name)) {
                    Some(other) => Err(format!("{} is no field of it", inside(other))),
                    None => Ok(()),
                }
            }
            (Self::List { items, least, most }, Value::Array(given)) => {
                let long = given.len() as u64;
                if long < *least {
                    return Err(format!("{here} has {long} items, fewer than {least}"));
                }
                if let Some(most) = most.filter(|most| long > *most) {
                    return Err(format!("{here} has {long} items, more than {most}"));
                }
                let mut given = given.iter().enumerate();
                given.try_for_each(|(nth, value)| items.check(&format!("{at}[{nth}]"), value))
            }
            (Self::Text { one_of, longest }, Value::String(text)) => {
                if !one_of.is_empty() && !one_of.contains(text) {
                    return Err(format!("{here} is {text:?}, not {}", one_of.join(" or ")));
                }
                match longest.filter(|longest| text.chars().count() as u64 > *longest) {
                    Some(longest) => Err(format!("{here} is longer than {longest} characters")),
                    None => Ok(()),
                }
            }
            (Self::Number, Value::Number(_)) | (Self::Boolean, Value::Bool(_)) => Ok(()),
            (Self::Integer, Value::Number(number)) => {
                match number.as_f64().is_some_and(|number| number.fract() == 0.0) {
                    true => Ok(()),
                    false => Err(format!("{here} is {number}, not {self}")),
                }
            }
            _ => Err(format!("{here} is {}, not {self}", kind_of(value))),
        }
    }
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Object(_) => "an object",
            Self::List { .. } => "a list",
            Self::Text { .. } => "text",
            Self::Number => "a number",
            Self::Integer => "a whole number",
            Self::Boolean => "true or false",
        })
    }
}

/// Where what [`Shape::at`] finds at `path` is, as a JSON pointer.
pub fn pointer(path: &str) -> String {
    match path {
        "" => String::new(),
        path => format!("/{}", path.replace('.', "/")),
    }
}

/// The fields of the object `schema` describes.
fn fields(at: &str, schema: &Value, depth: usize) -> Result<Vec<Field>, String> {
    let properties = schema["properties"].as_object();
    let Some(properties) = properties.filter(|fields| !fields.is_empty()) else {
        return Err(format!("{at} has no \"properties\", so it says no field"));
    };
    if schema.get("additionalProperties") != Some(&Value::Bool(false))
        && schema.get("additionalProperties").is_some()
    {
        return Err(format!(
            "{at} can only have \"additionalProperties\": false, since no field is taken that it \
             does not name"
        ));
    }
    let required = match schema.get("required") {
        None => Vec::new(),
        Some(names) => texts_in(names)
            .ok_or_else(|| format!("the \"required\" of {at} is no list of different names"))?,
    };
    if let Some(other) = required.iter().find(|name| !properties.contains_key(*name)) {
        return Err(format!(
            "{at} requires {other:?}, which is not in its \"properties\""
        ));
    }
    let fields = properties.iter().map(|(name, schema)| {
        if !is_name(name) {
            return Err(format!(
                "{at} has the field {name:?}. A field's name is a letter and then letters, digits, \
                 underscores and hyphens, at most {NAME_LIMIT} in all"
            ));
        }
        Ok(Field {
            name: name.clone(),
            required: required.contains(name),
            shape: Shape::read(&format!("{at}.{name}"), schema, depth + 1)?,
        })
    });
    fields.collect()
}

/// Whether `name` can be a field's, so a path to it needs no escaping.
fn is_name(name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    name.len() <= NAME_LIMIT
        && name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name.bytes().all(plain)
}

/// The texts in a list of nothing else, none of them twice.
fn texts_in(list: &Value) -> Option<Vec<String>> {
    let mut texts: Vec<String> = Vec::new();
    for text in list.as_array()? {
        let text = text.as_str()?;
        if texts.iter().any(|known| known == text) {
            return None;
        }
        texts.push(text.to_owned());
    }
    Some(texts)
}

/// What the last code block of a message holds, of those that say they are JSON or nothing. No
/// line of a JSON text can end the block it is in, since a line break in a string is escaped.
fn last_block(message: &str) -> Option<String> {
    let mut last = None;
    // The block a line is in: how many ticks opened it, whether it can hold JSON, and its lines.
    let mut open: Option<(usize, bool, String)> = None;
    for line in message.lines() {
        let text = line.trim();
        let ticks = text.bytes().take_while(|byte| *byte == b'`').count();
        let after = text[ticks..].trim();
        match &mut open {
            Some((opened, _, _)) if ticks >= *opened && after.is_empty() => {
                last = open
                    .take()
                    .and_then(|(_, fits, block)| fits.then_some(block))
                    .or(last);
            }
            Some((_, _, block)) => {
                block.push_str(line);
                block.push('\n');
            }
            None if ticks >= 3 && !after.contains('`') => {
                let fits = after.is_empty() || after.eq_ignore_ascii_case("json");
                open = Some((ticks, fits, String::new()));
            }
            None => {}
        }
    }
    // One left open goes on to the end of the message.
    let rest = open.and_then(|(_, fits, block)| fits.then_some(block));
    rest.or(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tasks() -> Returns {
        let schema = json!({
            "type": "object",
            "properties": {
                "verdict": { "type": "string", "enum": ["split", "whole"] },
                "tasks": {
                    "type": "array", "minItems": 1, "maxItems": 3,
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "maxLength": 20 },
                            "size": { "type": "integer" },
                            "risky": { "type": "boolean" },
                        },
                        "required": ["title"],
                    },
                },
                "note": { "type": "string", "description": "Anything else." },
            },
            "required": ["verdict", "tasks"],
            "additionalProperties": false,
        });
        Returns::read(&schema).unwrap()
    }

    #[test]
    fn an_answer_that_ends_with_the_object_returns_it_whole() {
        let object = json!({ "verdict": "split", "tasks": [{ "title": "하나", "size": 2.0 }] });
        let fenced = |mark: &str| format!("Here it is.\n\n{mark}\n{object:#}\n```\n");
        for answer in [
            fenced("```json"),
            fenced("  ```JSON"),
            fenced("```"),
            object.to_string(),
            // Cut before the last line of the block, the object is still whole.
            format!("```json\n{object}"),
            // Blocks that are no JSON do not stand in its way, nor does what it said before.
            format!("```json\n{{}}\n```\n````json\n{object}\n````\n```sh\nls\n```\nDone."),
        ] {
            assert_eq!(tasks().found(&answer), Ok(object.clone()), "{answer}");
        }
    }

    #[test]
    fn an_answer_of_another_shape_says_where_it_differs() {
        let returned = |object: Value| tasks().found(&format!("```json\n{object}\n```"));
        let one = json!([{ "title": "One" }]);
        let long = "a".repeat(21);
        for (object, why) in [
            (json!([]), "the object is a list, not an object"),
            (json!({ "verdict": "split" }), "tasks is missing"),
            (
                json!({ "verdict": "both", "tasks": one }),
                "verdict is \"both\", not split or whole",
            ),
            (
                json!({ "verdict": "split", "tasks": [] }),
                "tasks has 0 items, fewer than 1",
            ),
            (
                json!({ "verdict": "split", "tasks": [1, 2, 3, 4] }),
                "tasks has 4 items, more than 3",
            ),
            (
                json!({ "verdict": "split", "tasks": [{ "title": "One" }, { "size": 1 }] }),
                "tasks[1].title is missing",
            ),
            (
                json!({ "verdict": "split", "tasks": [{ "title": long }] }),
                "tasks[0].title is longer than 20 characters",
            ),
            (
                json!({ "verdict": "split", "tasks": [{ "title": "One", "size": 1.5 }] }),
                "tasks[0].size is 1.5, not a whole number",
            ),
            (
                json!({ "verdict": "split", "tasks": [{ "title": "One", "risky": "no" }] }),
                "tasks[0].risky is text, not true or false",
            ),
            (
                json!({ "verdict": "split", "tasks": one, "note": null }),
                "note is null, not text",
            ),
            (
                json!({ "verdict": "split", "tasks": one, "more": 1 }),
                "more is no field of it",
            ),
        ] {
            assert_eq!(returned(object), Err(why.to_owned()));
        }
        let unread = |answer: &str| tasks().found(answer).unwrap_err();
        assert_eq!(unread("Done."), "its last message has no ```json block");
        assert_eq!(
            unread("```sh\nls\n```"),
            "its last message has no ```json block"
        );
        let cut = unread("```json\n{ \"verdict\": \"split\", \"tas");
        assert!(cut.contains("cannot be read: EOF"), "{cut}");
    }

    #[test]
    fn a_schema_that_says_more_than_tern_checks_is_refused() {
        let refused = |schema: Value| Returns::read(&schema).unwrap_err();
        let field =
            |field: Value| refused(json!({ "type": "object", "properties": { "a": field } }));
        for (why, said) in [
            (refused(json!("text")), "returns needs a \"type\""),
            (
                refused(json!({ "type": "string" })),
                "returns is text, not an object",
            ),
            (
                refused(json!({ "type": "object" })),
                "has no \"properties\"",
            ),
            (
                refused(json!({
                    "type": "object", "properties": { "a": { "type": "string" } },
                    "required": ["b"],
                })),
                "requires \"b\"",
            ),
            (
                refused(json!({
                    "type": "object", "properties": { "a": { "type": "string" } },
                    "additionalProperties": true,
                })),
                "\"additionalProperties\": false",
            ),
            (
                refused(json!({ "type": "object", "properties": { "a.b": { "type": "string" } } })),
                "the field \"a.b\"",
            ),
            (
                field(json!({ "type": "string", "pattern": "^a" })),
                "returns.a has \"pattern\", which tern does not check for the type string",
            ),
            (
                field(json!({ "type": ["string", "null"] })),
                "returns.a needs a \"type\"",
            ),
            (
                field(json!({ "type": "string", "enum": [] })),
                "the enum of returns.a",
            ),
            (
                field(json!({ "type": "string", "enum": ["a", "a"] })),
                "the enum of returns.a",
            ),
            (
                field(json!({ "type": "array" })),
                "returns.a does not say its items",
            ),
            (
                field(json!({ "type": "array", "items": { "type": "date" } })),
                "returns.a[] needs a \"type\"",
            ),
            (
                field(json!({
                    "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 1,
                })),
                "a maxItems below its minItems",
            ),
            (
                field(json!({ "type": "array", "items": { "type": "number" }, "maxItems": -1 })),
                "the maxItems of returns.a is no count",
            ),
        ] {
            assert!(why.contains(said), "{why}");
        }
        let deep = (0..=DEPTH_LIMIT).fold(
            json!({ "type": "string" }),
            |inner, _| json!({ "type": "object", "properties": { "a": inner } }),
        );
        assert!(refused(deep).contains("levels deep"));
    }

    #[test]
    fn a_path_leads_only_to_what_is_always_there() {
        let returns = tasks();
        let Ok(Shape::List { items, most, .. }) = returns.shape().at("tasks") else {
            panic!("tasks is no list");
        };
        assert_eq!(*most, Some(3));
        assert!(matches!(items.at("title"), Ok(Shape::Text { .. })));
        assert_eq!(items.at(""), Ok(&**items));
        let why = |path: &str| returns.shape().at(path).unwrap_err();
        assert!(why("note").contains("can be left out"));
        assert!(why("tasks.title").contains("there is no \"title\" in a list"));
        assert!(why("task").contains("among its fields verdict, tasks, note"));
        assert_eq!(pointer("tasks"), "/tasks");
        assert_eq!(pointer("a.b"), "/a/b");
    }
}
