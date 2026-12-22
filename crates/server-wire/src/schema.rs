//! Just enough of Effect Schema to re-encode a stored row as upstream sends
//! it: a struct's fields come out in the schema's order, keys it does not
//! declare are dropped, trimmed strings are trimmed, and times are written as
//! `toISOString` writes them. A value the schema would refuse is `None`, and
//! the caller refuses the request.

use serde_json::{Map, Value};

/// What a field holds.
#[derive(Debug)]
pub enum Kind {
    /// `Schema.String`.
    String,
    /// `TrimmedNonEmptyString` and the ids built on it, with an optional
    /// `isMaxLength` in UTF-16 units.
    Trimmed {
        max: Option<usize>,
    },
    /// `ProviderDriverKind` and `ProviderInstanceId`: a trimmed slug of at most 64 characters.
    Slug,
    /// `GitRefName`: ASCII white space trimmed, and refused when nothing is left. Unicode white
    /// space stays, as Git allows it in a name.
    GitRef,
    /// `Schema.String` with `isMaxLength` in UTF-16 units.
    MaxString(usize),
    /// `Schema.Finite`: any JSON number.
    Finite,
    /// A trimmed string of at most 512 characters that only holds
    /// `[A-Za-z0-9._-]`, as `ToolActivityNativeAppReference` checks an app id.
    AppId,
    /// `Schema.Int` with a lower bound.
    Int {
        min: Option<i64>,
    },
    Boolean,
    Literal(&'static [&'static str]),
    /// `Schema.DateTimeUtc` on the wire, `DateTimeUtcFromString` in storage.
    DateTime,
    /// `Schema.Unknown`: kept as it is.
    Unknown,
    Array(&'static Kind),
    /// `Schema.Record(TrimmedNonEmptyString, …)`. Upstream wrote the keys trimmed, so a key that
    /// is not is refused rather than trimmed into a possible collision.
    Record(&'static Kind),
    Struct(&'static [Field]),
    /// `Schema.Union` of members upstream tries in order; the first that takes the value wins.
    Union(&'static [Kind]),
    /// A schema with a transformation, written out by hand.
    Custom(fn(&Value) -> Option<Value>),
    /// A union of `Schema.TaggedStruct`s, told apart by `_tag`.
    Tagged(&'static [(&'static str, &'static [Field])]),
}

#[derive(Debug, Clone, Copy)]
pub enum Presence {
    Required,
    /// `Schema.optional` and `Schema.optionalKey`: the key may be missing.
    Optional,
    /// `Schema.NullOr`: required, and may be `null`.
    Nullable,
    /// `Schema.optional(Schema.NullOr(…))`: may be missing or `null`.
    OptionalNullable,
    /// `withDecodingDefault`: a missing key decodes to this value, so it goes out.
    Default(fn() -> Value),
}

#[derive(Debug)]
pub struct Field {
    pub key: &'static str,
    pub kind: Kind,
    pub presence: Presence,
}

pub const fn required(key: &'static str, kind: Kind) -> Field {
    Field {
        key,
        kind,
        presence: Presence::Required,
    }
}

pub const fn optional(key: &'static str, kind: Kind) -> Field {
    Field {
        key,
        kind,
        presence: Presence::Optional,
    }
}

pub const fn nullable(key: &'static str, kind: Kind) -> Field {
    Field {
        key,
        kind,
        presence: Presence::Nullable,
    }
}

pub const fn optional_nullable(key: &'static str, kind: Kind) -> Field {
    Field {
        key,
        kind,
        presence: Presence::OptionalNullable,
    }
}

pub const fn defaulted(key: &'static str, kind: Kind, default: fn() -> Value) -> Field {
    Field {
        key,
        kind,
        presence: Presence::Default(default),
    }
}

pub const TRIMMED: Kind = Kind::Trimmed { max: None };

/// Re-encodes `value` as `kind`.
pub fn encode(kind: &Kind, value: &Value) -> Option<Value> {
    match kind {
        Kind::String => value.as_str().map(|_| value.clone()),
        Kind::Trimmed { max } => {
            let trimmed = trimmed(value)?;
            max.is_none_or(|max| utf16_len(trimmed) <= max)
                .then(|| Value::String(trimmed.to_owned()))
        }
        Kind::Slug => {
            let slug = trimmed(value)?;
            let mut chars = slug.chars();
            let valid = slug.len() <= 64
                && chars
                    .next()
                    .is_some_and(|first| first.is_ascii_alphabetic())
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            valid.then(|| Value::String(slug.to_owned()))
        }
        Kind::AppId => {
            let id = trimmed(value)?;
            let valid = id.len() <= 512
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            valid.then(|| Value::String(id.to_owned()))
        }
        Kind::GitRef => {
            let trimmed = value
                .as_str()?
                .trim_matches(|c: char| c == ' ' || ('\u{9}'..='\u{d}').contains(&c));
            (!trimmed.is_empty()).then(|| Value::String(trimmed.to_owned()))
        }
        Kind::MaxString(max) => (utf16_len(value.as_str()?) <= *max).then(|| value.clone()),
        Kind::Finite => value.is_number().then(|| value.clone()),
        Kind::Int { min } => {
            let n = value.as_i64()?;
            // `Number.isSafeInteger`: below 2^53 either way.
            let safe = n.unsigned_abs() < (1 << 53);
            (safe && min.is_none_or(|min| n >= min)).then(|| value.clone())
        }
        Kind::Boolean => value.is_boolean().then(|| value.clone()),
        Kind::Literal(literals) => {
            let text = value.as_str()?;
            literals.contains(&text).then(|| value.clone())
        }
        Kind::DateTime => {
            let text = value.as_str()?;
            (iso(text)? == text).then(|| value.clone())
        }
        Kind::Unknown => Some(value.clone()),
        Kind::Array(item) => value
            .as_array()?
            .iter()
            .map(|value| encode(item, value))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array),
        Kind::Record(item) => value
            .as_object()?
            .iter()
            .map(|(key, value)| {
                let kept = !key.is_empty() && js_trim(key) == key;
                kept.then(|| Some((key.clone(), encode(item, value)?)))
                    .flatten()
            })
            .collect::<Option<Map<_, _>>>()
            .map(Value::Object),
        Kind::Struct(fields) => {
            encode_struct(fields, value.as_object()?, Stage::Decode).map(Value::Object)
        }
        Kind::Union(members) => members.iter().find_map(|member| encode(member, value)),
        Kind::Custom(encode) => encode(value),
        Kind::Tagged(members) => {
            let object = value.as_object()?;
            let tag = object.get("_tag")?.as_str()?;
            let (tag, fields) = members.iter().find(|(name, _)| *name == tag)?;
            let mut out = Map::new();
            out.insert("_tag".to_owned(), Value::String((*tag).to_owned()));
            out.extend(encode_struct(fields, object, Stage::Decode)?);
            Some(Value::Object(out))
        }
    }
}

/// Which side of a value's trip through upstream a struct is encoded for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Decoding a stored row: an optional field is missing or holds a value.
    Decode,
    /// Encoding the answer after code set some optional fields to
    /// `undefined`, which `Schema.toCodecJson` writes as `null`. Callers mark
    /// those with `null`.
    Wire,
}

/// A struct's fields in the schema's order, without the keys it does not
/// declare.
pub fn encode_struct(
    fields: &[Field],
    object: &Map<String, Value>,
    stage: Stage,
) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for field in fields {
        match (object.get(field.key), field.presence) {
            (None, Presence::Optional | Presence::OptionalNullable) => {}
            (None, Presence::Default(default)) => {
                out.insert(field.key.to_owned(), default());
            }
            (None, _) => return None,
            (Some(Value::Null), Presence::Optional) if stage == Stage::Wire => {
                out.insert(field.key.to_owned(), Value::Null);
            }
            (Some(Value::Null), Presence::Nullable | Presence::OptionalNullable) => {
                out.insert(field.key.to_owned(), Value::Null);
            }
            (Some(value), _) => {
                out.insert(field.key.to_owned(), encode(&field.kind, value)?);
            }
        }
    }
    Some(out)
}

/// A string as `TrimmedNonEmptyString` decodes it: trimmed, and refused when
/// nothing is left.
fn trimmed(value: &Value) -> Option<&str> {
    let trimmed = js_trim(value.as_str()?);
    (!trimmed.is_empty()).then_some(trimmed)
}

/// What JavaScript's `String.prototype.trim` strips: its white space and
/// line terminators, which differ from Rust's `char::is_whitespace`.
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// A string's JavaScript `length`.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The time as `Date.prototype.toISOString` writes it, when `text` names one.
fn iso(text: &str) -> Option<String> {
    crate::time::parse_millis(text).map(crate::time::iso)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_struct_comes_out_in_schema_order_without_undeclared_keys() {
        const FIELDS: &[Field] = &[
            required("b", Kind::String),
            optional("a", Kind::Boolean),
            nullable("c", TRIMMED),
        ];
        let value = json!({ "c": "  x ", "extra": 1, "a": true, "b": "y" });
        assert_eq!(
            serde_json::to_string(&encode(&Kind::Struct(FIELDS), &value).unwrap()).unwrap(),
            r#"{"b":"y","a":true,"c":"x"}"#
        );
        let missing_optional = json!({ "b": "y", "c": null });
        assert_eq!(
            encode(&Kind::Struct(FIELDS), &missing_optional),
            Some(json!({ "b": "y", "c": null }))
        );
        for refused in [
            json!({ "c": null }),
            json!({ "b": "y" }),
            json!({ "b": "y", "a": null, "c": null }),
            json!({ "b": "y", "c": "   " }),
            json!({ "b": 1, "c": null }),
        ] {
            assert_eq!(encode(&Kind::Struct(FIELDS), &refused), None, "{refused}");
        }
    }

    #[test]
    fn trimming_follows_javascript() {
        assert_eq!(js_trim("\u{FEFF}\u{3000} id \u{2028}"), "id");
        // U+0085 is white space to Rust but not to JavaScript.
        assert_eq!(js_trim("\u{0085}id"), "\u{0085}id");
        assert_eq!(utf16_len("a😀"), 3);
    }

    #[test]
    fn numbers_must_be_safe_integers_above_the_bound() {
        let non_negative = Kind::Int { min: Some(0) };
        assert_eq!(encode(&non_negative, &json!(0)), Some(json!(0)));
        assert_eq!(encode(&non_negative, &json!(-1)), None);
        assert_eq!(encode(&non_negative, &json!(1.5)), None);
        assert_eq!(
            encode(&non_negative, &json!(9_007_199_254_740_992_i64)),
            None
        );
        assert_eq!(
            encode(&Kind::Int { min: None }, &json!(-9_007_199_254_740_991_i64)),
            Some(json!(-9_007_199_254_740_991_i64))
        );
    }

    #[test]
    fn only_times_written_as_to_iso_string_writes_them_pass() {
        for time in ["2026-12-02T05:37:35.123Z", "9999-12-31T23:59:59.000Z"] {
            assert_eq!(
                encode(&Kind::DateTime, &json!(time)),
                Some(json!(time)),
                "{time}"
            );
        }
        for other in [
            "2026-12-02T05:37:35Z",
            "2026-12-02T05:37:35.1234Z",
            "2026-12-02T14:37:35.123+09:00",
            "2026-13-02T05:37:35.123Z",
            "yesterday",
        ] {
            assert_eq!(encode(&Kind::DateTime, &json!(other)), None, "{other}");
        }
    }

    #[test]
    fn tagged_members_put_the_tag_first() {
        const MEMBERS: &[(&str, &[Field])] = &[("site", &[required("url", TRIMMED)])];
        let value = json!({ "url": "u", "_tag": "site" });
        assert_eq!(
            serde_json::to_string(&encode(&Kind::Tagged(MEMBERS), &value).unwrap()).unwrap(),
            r#"{"_tag":"site","url":"u"}"#
        );
        assert_eq!(
            encode(&Kind::Tagged(MEMBERS), &json!({ "_tag": "other" })),
            None
        );
    }

    #[test]
    fn slugs_and_app_ids_are_checked_as_upstream_checks_them() {
        assert!(encode(&Kind::Slug, &json!("claudeAgent")).is_some());
        assert!(encode(&Kind::Slug, &json!("1codex")).is_none());
        assert!(encode(&Kind::Slug, &json!("a".repeat(65))).is_none());
        assert!(encode(&Kind::AppId, &json!("com.apple.Safari")).is_some());
        assert!(encode(&Kind::AppId, &json!("com apple")).is_none());
    }
}
