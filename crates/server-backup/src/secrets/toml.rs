//! Reads a TOML file as the value its JSON would be and writes back only what changed in it, so
//! both kinds of settings lose their credentials by the same rules.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

/// Settings nest a few levels. A made-up file could nest until the stack ends.
const DEPTH_LIMIT: usize = 64;

/// A string in any of its four forms.
#[expect(
    clippy::expect_used,
    reason = "a constant pattern that the tests below compile"
)]
static STRING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\A(?:"""(?s:(?:[^\\]|\\.)*?)"{3,5}|'''(?s:.*?)'{3,5}|"(?:[^"\\\n]|\\.)*"|'[^'\n]*')"#,
    )
    .expect("a constant pattern")
});

/// A TOML file as a value, with where each single value and each comment is in its text.
pub struct Toml<'a> {
    text: &'a str,
    pub value: Value,
    /// By their JSON pointers.
    singles: Vec<(String, Range<usize>)>,
    comments: Vec<Range<usize>>,
}

impl<'a> Toml<'a> {
    /// `None` when `text` is no TOML.
    pub fn read(text: &'a str) -> Option<Self> {
        let mut reader = Reader {
            at: text.len() - text.trim_start_matches('\u{feff}').len(),
            toml: Self {
                text,
                value: json!({}),
                singles: Vec::new(),
                comments: Vec::new(),
            },
        };
        let mut table = String::new();
        loop {
            reader.space();
            if reader.at == text.len() {
                return Some(reader.toml);
            }
            if reader.eats("[[") {
                table = reader.table(true)?;
            } else if reader.eats("[") {
                table = reader.table(false)?;
            } else {
                reader.field(&table)?;
            }
            // Nothing else goes on the line.
            let rest = &text[reader.at..];
            let rest = rest.trim_start_matches([' ', '\t', '\r']);
            if !(rest.is_empty() || rest.starts_with(['\n', '#'])) {
                return None;
            }
        }
    }

    pub fn comments(&self) -> impl Iterator<Item = &'a str> {
        self.comments.iter().map(|at| &self.text[at.clone()])
    }

    /// The text with the single values of `value`, an empty string for each it has no more, and
    /// with its comments as `comment` gives them.
    pub fn with(&self, value: &Value, comment: impl Fn(&str) -> Option<String>) -> String {
        let changed = self.singles.iter().filter_map(|(pointer, at)| {
            let now = value.pointer(pointer);
            (now != self.value.pointer(pointer)).then(|| {
                let now = now.and_then(Value::as_str).unwrap_or_default();
                (at.clone(), json!(now).to_string())
            })
        });
        let comments = (self.comments.iter())
            .filter_map(|at| Some((at.clone(), comment(&self.text[at.clone()])?)));
        let mut changed: Vec<_> = changed.chain(comments).collect();
        changed.sort_by_key(|(at, _)| at.start);
        let (mut written, mut done) = (String::new(), 0);
        for (at, new) in changed {
            written.push_str(&self.text[done..at.start]);
            written.push_str(&new);
            done = at.end;
        }
        written + &self.text[done..]
    }
}

struct Reader<'a> {
    at: usize,
    toml: Toml<'a>,
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        &self.toml.text[self.at..]
    }

    fn eats(&mut self, mark: &str) -> bool {
        let eats = self.rest().starts_with(mark);
        self.at += if eats { mark.len() } else { 0 };
        eats
    }

    /// Goes past white space, line ends and comments.
    fn space(&mut self) {
        loop {
            self.at = self.toml.text.len() - self.rest().trim_start().len();
            if !self.rest().starts_with('#') {
                return;
            }
            let end = self.rest().find('\n').unwrap_or(self.rest().len());
            self.toml.comments.push(self.at..self.at + end);
            self.at += end;
        }
    }

    /// `a.b]` or `a.b]]`: the pointer of the table it opens.
    fn table(&mut self, listed: bool) -> Option<String> {
        let mut names = self.names()?;
        let last = if listed { names.pop() } else { None };
        let mut table = String::new();
        for name in names {
            self.enter(&mut table, &name)?;
        }
        let Some(last) = last else {
            return self.eats("]").then_some(table);
        };
        let tables = format!("{table}/{}", escaped(&last));
        if self.toml.value.pointer(&tables).is_none() {
            self.put(&table, &last, json!([]))?;
        }
        let list = self.toml.value.pointer_mut(&tables)?.as_array_mut()?;
        list.push(json!({}));
        let table = format!("{tables}/{}", list.len() - 1);
        self.eats("]]").then_some(table)
    }

    /// `a.b = value` in `table`.
    fn field(&mut self, table: &str) -> Option<()> {
        let mut names = self.names()?;
        let last = names.pop()?;
        let mut table = table.to_owned();
        for name in names {
            self.enter(&mut table, &name)?;
        }
        if !self.eats("=") {
            return None;
        }
        self.space();
        // A second value would hide the first one.
        let pointer = format!("{table}/{}", escaped(&last));
        if self.toml.value.pointer(&pointer).is_some() {
            return None;
        }
        self.put(&table, &last, Value::Null)?;
        self.value(&pointer)
    }

    /// The names in `a."b.c".d`, and the space around them.
    fn names(&mut self) -> Option<Vec<String>> {
        let mut names = Vec::new();
        loop {
            self.space();
            if self.rest().starts_with(['"', '\'']) {
                names.push(self.string()?);
            } else {
                let is_bare = |c: char| c.is_alphanumeric() || "_-".contains(c);
                let end = self.rest().find(|c| !is_bare(c))?;
                names.push((end > 0).then(|| self.rest()[..end].to_owned())?);
                self.at += end;
            }
            self.space();
            if !self.eats(".") {
                return Some(names);
            }
        }
    }

    /// Goes into the table `name` of `table`, the last one of a list, and makes one if need be.
    fn enter(&mut self, table: &mut String, name: &str) -> Option<()> {
        let inner = format!("{table}/{}", escaped(name));
        if self.toml.value.pointer(&inner).is_none() {
            self.put(table, name, json!({}))?;
        }
        *table = inner;
        match self.toml.value.pointer(table)? {
            Value::Array(list) => *table += &format!("/{}", list.len().checked_sub(1)?),
            Value::Object(_) => {}
            _ => return None,
        }
        Some(())
    }

    fn put(&mut self, table: &str, name: &str, value: Value) -> Option<()> {
        if table.matches('/').count() >= DEPTH_LIMIT {
            return None;
        }
        let fields: &mut Map<_, _> = self.toml.value.pointer_mut(table)?.as_object_mut()?;
        fields.insert(name.to_owned(), value);
        Some(())
    }

    /// Reads the value for the place at `pointer`.
    fn value(&mut self, pointer: &str) -> Option<()> {
        if pointer.matches('/').count() > DEPTH_LIMIT {
            return None;
        }
        let start = self.at;
        let value = if self.eats("[") {
            *self.toml.value.pointer_mut(pointer)? = json!([]);
            for index in 0.. {
                self.space();
                if self.eats("]") {
                    break;
                }
                let list = self.toml.value.pointer_mut(pointer)?.as_array_mut()?;
                list.push(Value::Null);
                self.value(&format!("{pointer}/{index}"))?;
                self.space();
                if !self.eats(",") && !self.rest().starts_with(']') {
                    return None;
                }
            }
            return Some(());
        } else if self.eats("{") {
            *self.toml.value.pointer_mut(pointer)? = json!({});
            loop {
                self.space();
                if self.eats("}") {
                    return Some(());
                }
                self.field(pointer)?;
                self.space();
                if !self.eats(",") && !self.rest().starts_with('}') {
                    return None;
                }
            }
        } else if self.rest().starts_with(['"', '\'']) {
            Value::String(self.string()?)
        } else {
            let is_bare = |c: char| c.is_ascii_alphanumeric() || "+-_.: ".contains(c);
            let end = self.rest().find(|c| !is_bare(c));
            let bare = self.rest()[..end.unwrap_or(self.rest().len())].trim_end();
            self.at += bare.len();
            if bare.is_empty() {
                return None;
            }
            // A date and a hexadecimal number are read as text.
            serde_json::from_str(&bare.replace('_', "")).unwrap_or_else(|_| json!(bare))
        };
        self.toml.singles.push((pointer.to_owned(), start..self.at));
        *self.toml.value.pointer_mut(pointer)? = value;
        Some(())
    }

    fn string(&mut self) -> Option<String> {
        let found = STRING.find(self.rest())?.as_str();
        self.at += found.len();
        let marks = if found.len() >= 6 && found[1..].starts_with(&found[..1].repeat(2)) {
            3
        } else {
            1
        };
        let mut inside = &found[marks..found.len() - marks];
        if marks == 3 {
            let line = inside.strip_prefix('\r').unwrap_or(inside);
            inside = line.strip_prefix('\n').unwrap_or(inside);
        }
        Some(if found.starts_with('"') {
            unescaped(inside)
        } else {
            inside.to_owned()
        })
    }
}

/// A name as a part of a JSON pointer.
fn escaped(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn unescaped(text: &str) -> String {
    let (mut plain, mut rest) = (String::new(), text.chars());
    while let Some(next) = rest.next() {
        if next != '\\' {
            plain.push(next);
            continue;
        }
        let digits = match rest.next() {
            Some('x') => 2,
            Some('u') => 4,
            Some('U') => 8,
            // A line that goes on.
            Some(space) if space.is_whitespace() => {
                rest = rest.as_str().trim_start().chars();
                continue;
            }
            Some(mark) => {
                plain.push(match mark {
                    'b' => '\u{8}',
                    'e' => '\u{1b}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    same => same,
                });
                continue;
            }
            None => break,
        };
        let code: String = rest.by_ref().take(digits).collect();
        let code = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32);
        plain.push(code.unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r##"# made by hand
model = "gpt" # "the" one
a."b.c".d = 1_000
list = [
  "x", # first
  ['y', 2.5], { z = true, "w" = [] },
]
long = """
one \
   two\t"three""""
raw = '''C:\new'''
day = 1979-05-27 07:32:00

[servers.x]
url = "https://a/\u00e9"

[[hook]]
name = "one"
[hook.env]
A = '1'
[[hook]]
name = "two"
"##;

    #[test]
    fn a_file_reads_as_its_json_would() {
        let read = Toml::read(FILE).unwrap();
        assert_eq!(
            read.value,
            json!({
                "model": "gpt",
                "a": { "b.c": { "d": 1000 } },
                "list": ["x", ["y", 2.5], { "z": true, "w": [] }],
                "long": "one two\t\"three\"",
                "raw": "C:\\new",
                "day": "1979-05-27 07:32:00",
                "servers": { "x": { "url": "https://a/é" } },
                "hook": [{ "name": "one", "env": { "A": "1" } }, { "name": "two" }],
            })
        );
        assert_eq!(read.with(&read.value, |_| None), FILE);
    }

    #[test]
    fn only_what_changed_is_written_anew() {
        let read = Toml::read("a = 'x' # y\n[t]\nb = [1, \"2\"]\nc = 3").unwrap();
        let changed = json!({ "a": "q\"", "t": { "b": [1, ""] } });
        assert_eq!(
            read.with(&changed, |comment| Some(comment.to_uppercase())),
            "a = \"q\\\"\" # Y\n[t]\nb = [1, \"\"]\nc = \"\""
        );
    }

    #[test]
    fn what_is_no_toml_is_not_read() {
        let deep = format!("a = {}", "[".repeat(100_000));
        let long = format!("{} = 1", vec!["a"; 1000].join("."));
        for text in [
            "a",
            "a =",
            "a = [1",
            "a = \"x",
            "a = 1\na = 2",
            "a = 1 b = 2",
            "[a",
            "{}",
            &deep,
            &long,
        ] {
            assert!(Toml::read(text).is_none(), "{:.20}", text);
        }
    }
}
