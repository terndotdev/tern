//! XML DOM and ZIP archive reading for office and EPUB documents, ported from
//! `upstream/apps/server/src/provider/documentTextWorker.ts`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use quick_xml::Reader;
use quick_xml::escape::{resolve_html5_entity, resolve_xml_entity};
use quick_xml::events::{BytesStart, Event};
use regex::Regex;

pub const MAX_EXPANDED: usize = 32 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 2048;
const MAX_XML_NODES: usize = 200_000;
const MAX_XML_DEPTH: usize = 128;

const PRESENTATIONML_NAMESPACES: &[&str] = &[
    "http://schemas.openxmlformats.org/presentationml/2006/main",
    "http://purl.oclc.org/ooxml/presentationml/main",
];
const WORDPROCESSINGML_NAMESPACES: &[&str] = &[
    "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
    "http://purl.oclc.org/ooxml/wordprocessingml/main",
];
const WORD_DRAWING_NAMESPACES: &[&str] = &[
    "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing",
    "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing",
];
const WORD_STYLE_ELEMENTS: &[&str] = &[
    "styles",
    "docDefaults",
    "rPrDefault",
    "style",
    "basedOn",
    "p",
    "pPr",
    "pStyle",
    "rPr",
    "rStyle",
    "vanish",
];
const WORD_STYLE_ATTRIBUTES: &[&str] = &["val", "type", "styleId", "default"];

const MARKUP_COMPATIBILITY_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
const ODF_DRAW_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const ODF_DRAW_OOO_NS: &str = "http://openoffice.org/2010/draw";
const ODF_STYLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const ODF_TEXT_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";

/// Parts the document never displays.
pub const HIDDEN: &[&str] = &[
    "head",
    "script",
    "style",
    "binary-data",
    "rPh",
    "delText",
    "moveFrom",
    "instrText",
    "delInstrText",
    "tracked-changes",
    "pPr",
    "positionH",
    "positionV",
    "sizeRelH",
    "sizeRelV",
    "fldData",
    "table-of-content-source",
    "illustration-index-source",
    "table-index-source",
    "object-index-source",
    "user-index-source",
    "alphabetical-index-source",
    "bibliography-source",
];

pub fn is_hidden_tag(name: &str) -> bool {
    HIDDEN.contains(&name)
}

#[expect(
    clippy::expect_used,
    reason = "the fixed true pattern alternates literal true and 1 with XML whitespace"
)]
static XML_SCHEMA_TRUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\r ]*(?:true|1)[\t\n\r ]*$").expect("valid xml schema true regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed none pattern surrounds a literal with XML whitespace"
)]
static XML_SCHEMA_NONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\r ]*none[\t\n\r ]*$").expect("valid xml schema none regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed XML whitespace class contains only space, tab and line breaks"
)]
static ODF_WS_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\r\n]+").expect("valid odf ws run regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed repeat pattern uses ASCII digits and an optional literal plus"
)]
static REPEAT_COUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t\r\n]*\+?[0-9]+[ \t\r\n]*$").expect("valid repeat count regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed outline pattern combines whitespace, an optional sign and decimal digits"
)]
static OUTLINE_INT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[+-]?\d+\s*$").expect("valid outline int regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed CSS pattern has balanced groups of display and visibility alternatives"
)]
static CSS_DISPLAY_NONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|;)\s*(?:display\s*:\s*none|visibility\s*:\s*(?:hidden|collapse))\s*(?:!important\s*)?(?:;|$)",
    )
    .expect("valid css display none regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed declaration matches display or all and a negated exclamation class"
)]
static CSS_IMPORTANT_DECL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^[\t\n\f\r ]*(display|all)[\t\n\f\r ]*:([^!]+)![\t\n\f\r ]*important[\t\n\f\r ]*$",
    )
    .expect("valid css important decl regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed value pattern surrounds literal none with CSS whitespace"
)]
static CSS_NONE_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\t\n\f\r ]*none[\t\n\f\r ]*$").expect("valid css none value regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed archive suffixes are literal alternatives after an escaped dot"
)]
static ARCHIVE_ENTRY_EXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(xml|rels|xhtml|html|htm|opf|svg)$").expect("valid archive entry ext regex")
});

#[derive(Debug)]
pub enum ExtractError {
    Truncation(&'static str),
    Message(String),
    TimedOut,
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncation(msg) => write!(f, "truncation: {msg}"),
            Self::Message(msg) => write!(f, "{msg}"),
            Self::TimedOut => write!(f, "timed out"),
        }
    }
}

pub fn check_cancelled(cancelled: &AtomicBool) -> Result<(), ExtractError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(ExtractError::TimedOut)
    } else {
        Ok(())
    }
}

pub fn is_xml_schema_true(value: &str) -> bool {
    XML_SCHEMA_TRUE.is_match(value)
}

#[derive(Debug, Clone)]
pub enum XmlChild {
    Node(XmlNode),
    Text(String),
}

#[derive(Debug, Clone, Default)]
pub struct XmlNode {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlChild>,
    pub image_description: Option<String>,
    pub pptx_hidden: bool,
    pub docx_hidden: bool,
    pub docx_hidden_content: bool,
    pub space_count: Option<usize>,
    pub word_outline_heading_level: Option<usize>,
    pub word_merge_covered: bool,
    pub word_horizontal_merge: Option<String>,
    pub word_style_attrs: Option<Vec<(String, String)>>,
    pub word_merge_table: bool,
    pub word_paragraph_style: Option<Option<String>>,
    pub has_text: bool,
    pub has_text_choice: bool,
    pub markup_compatibility: bool,
    pub has_selected_choice: bool,
    pub epub_table: bool,
    pub mathml_first_child_seen: Option<bool>,
    pub epub_block: bool,
    pub odf_inline_paragraphs: bool,
    pub odf_floating: bool,
    pub odf_paragraph_hidden: Option<bool>,
    pub odf_style_hidden: Option<bool>,
    pub odf_span_hidden: bool,
}

impl XmlNode {
    pub fn root() -> Self {
        Self {
            name: "root".to_owned(),
            ..Self::default()
        }
    }

    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, key: String, value: String) {
        if let Some((_, existing)) = self.attrs.iter_mut().find(|(k, _)| *k == key) {
            *existing = value;
        } else {
            self.attrs.push((key, value));
        }
    }

    pub fn word_style_attr(&self, key: &str) -> Option<&str> {
        self.word_style_attrs
            .as_ref()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn child_nodes(&self) -> impl Iterator<Item = &XmlNode> {
        self.children.iter().filter_map(|child| match child {
            XmlChild::Node(node) => Some(node),
            XmlChild::Text(_) => None,
        })
    }

    pub fn child_named(&self, name: &str) -> Option<&XmlNode> {
        self.child_nodes().find(|child| child.name == name)
    }

    pub fn word_style_child(&self, name: &str) -> Option<&XmlNode> {
        self.child_nodes()
            .find(|child| child.name == name && child.word_style_attrs.is_some())
    }
}

fn pptx_drawing_properties(name: &str) -> Option<&'static str> {
    match name {
        "sp" => Some("nvSpPr"),
        "grpSp" => Some("nvGrpSpPr"),
        "pic" => Some("nvPicPr"),
        "graphicFrame" => Some("nvGraphicFramePr"),
        "cxnSp" => Some("nvCxnSpPr"),
        _ => None,
    }
}

pub fn repeat_count(value: Option<&str>) -> Result<usize, ExtractError> {
    let Some(value) = value else {
        return Ok(1);
    };
    if !REPEAT_COUNT.is_match(value) {
        return Err(ExtractError::Message("Invalid repeat count".into()));
    }
    let trimmed = value.trim();
    let trimmed = trimmed.strip_prefix('+').unwrap_or(trimmed);
    let count: usize = trimmed
        .parse()
        .map_err(|_| ExtractError::Message("Invalid repeat count".into()))?;
    if count < 1 {
        return Err(ExtractError::Message("Invalid repeat count".into()));
    }
    Ok(count)
}

#[derive(Debug, Clone)]
pub struct OdfTextStyle {
    pub parent: Option<String>,
    pub hidden: Option<bool>,
    pub resolved: Option<Option<bool>>,
}

#[derive(Debug, Default)]
pub struct OdfStyleFamily {
    pub common: HashMap<String, OdfTextStyle>,
    pub automatic: HashMap<String, OdfTextStyle>,
}

#[derive(Debug, Default)]
pub struct OdfTextStyles {
    pub text: OdfStyleFamily,
    pub paragraph: OdfStyleFamily,
}

fn odf_text_style_hidden(styles: &mut OdfStyleFamily, name: &str) -> Option<bool> {
    if let Some(automatic) = styles.automatic.get(name) {
        if let Some(hidden) = automatic.hidden {
            return Some(hidden);
        }
        let parent = automatic.parent.clone()?;
        return odf_common_text_style_hidden(&mut styles.common, &parent);
    }
    odf_common_text_style_hidden(&mut styles.common, name)
}

fn odf_common_text_style_hidden(
    styles: &mut HashMap<String, OdfTextStyle>,
    name: &str,
) -> Option<bool> {
    let style = styles.get(name)?;
    if let Some(resolved) = style.resolved {
        return resolved;
    }
    let mut visited = Vec::new();
    let mut visited_set = HashSet::new();
    let mut current = Some(name.to_owned());
    let mut hidden: Option<bool> = None;
    while let Some(id) = current {
        if !visited_set.insert(id.clone()) {
            break;
        }
        let Some(style) = styles.get(&id) else {
            break;
        };
        if let Some(resolved) = style.resolved {
            hidden = resolved;
            break;
        }
        visited.push(id);
        if style.hidden.is_some() {
            hidden = style.hidden;
            break;
        }
        current = style.parent.clone();
    }
    for id in visited {
        if let Some(style) = styles.get_mut(&id) {
            style.resolved = Some(hidden);
        }
    }
    hidden
}

#[derive(Debug, Clone)]
struct WordStyleToggle {
    vanish: Option<bool>,
    based_on: Option<String>,
    toggled: Option<Option<bool>>,
}

pub struct WordStyleVisibility {
    character: HashMap<String, WordStyleToggle>,
    paragraph: HashMap<String, WordStyleToggle>,
    default_paragraph: Option<String>,
    table_can_toggle: bool,
    paragraph_can_toggle: bool,
}

pub enum WordStylesMode<'a> {
    Definitions,
    Runtime(&'a mut WordStyleVisibility),
}

fn word_vanish(attrs: &[(String, String)]) -> Option<bool> {
    let value = attrs
        .iter()
        .find(|(k, _)| k == "val")
        .map(|(_, v)| v.trim())
        .unwrap_or("true");
    match value {
        "true" | "1" | "on" => Some(true),
        "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

fn word_style_toggled(styles: &mut HashMap<String, WordStyleToggle>, id: &str) -> Option<bool> {
    let mut chain = Vec::new();
    let mut chain_set = HashSet::new();
    let mut toggled: Option<bool> = Some(false);
    let mut current = Some(id.to_owned());
    while let Some(cur) = current {
        let Some(style) = styles.get(&cur) else {
            break;
        };
        if let Some(cached) = style.toggled {
            toggled = cached;
            break;
        }
        if !chain_set.insert(cur.clone()) || style.vanish == Some(false) {
            toggled = None;
            if !chain.contains(&cur) {
                chain.push(cur);
            }
            break;
        }
        chain.push(cur);
        current = style.based_on.clone();
    }
    for cur in chain.into_iter().rev() {
        if let Some(style) = styles.get_mut(&cur) {
            if let Some(t) = toggled
                && style.vanish == Some(true)
            {
                toggled = Some(!t);
            }
            style.toggled = Some(toggled);
        }
    }
    toggled
}

fn collect_all_named<'a>(node: &'a XmlNode, name: &str, skip: &[&str], out: &mut Vec<&'a XmlNode>) {
    for child in node.child_nodes() {
        if child.name == name {
            out.push(child);
        } else if !skip.contains(&child.name.as_str()) {
            collect_all_named(child, name, skip, out);
        }
    }
}

pub fn word_style_visibility(styles: &XmlNode) -> Option<WordStyleVisibility> {
    let definitions = styles.word_style_child("styles")?;
    let run_defaults = definitions
        .word_style_child("docDefaults")
        .and_then(|d| d.word_style_child("rPrDefault"));
    if run_defaults
        .and_then(|d| d.word_style_child("rPr"))
        .and_then(|r| r.word_style_child("vanish"))
        .and_then(|v| v.word_style_attrs.as_deref())
        .and_then(word_vanish)
        == Some(true)
    {
        return None;
    }
    let mut character = HashMap::new();
    let mut paragraph = HashMap::new();
    let mut default_paragraph = None;
    let mut table_can_toggle = false;
    for style in definitions.child_nodes() {
        if style.name != "style" {
            continue;
        }
        let Some(style_id) = style.word_style_attr("styleId") else {
            continue;
        };
        let style_type = style.word_style_attr("type");
        if style_type == Some("table") {
            let mut vanishes = Vec::new();
            collect_all_named(style, "vanish", &["rPrChange"], &mut vanishes);
            if vanishes
                .into_iter()
                .any(|node| node.word_style_attrs.as_deref().and_then(word_vanish) == Some(true))
            {
                table_can_toggle = true;
            }
            continue;
        }
        let defined = WordStyleToggle {
            vanish: style
                .word_style_child("rPr")
                .and_then(|r| r.word_style_child("vanish"))
                .and_then(|v| v.word_style_attrs.as_deref())
                .and_then(word_vanish),
            based_on: style
                .word_style_child("basedOn")
                .and_then(|b| b.word_style_attr("val"))
                .map(str::to_owned),
            toggled: None,
        };
        if style_type == Some("character") {
            character.insert(style_id.to_owned(), defined);
        } else if style_type.unwrap_or("paragraph") == "paragraph" {
            paragraph.insert(style_id.to_owned(), defined);
            if matches!(
                style.word_style_attr("default").map(str::trim),
                Some("true" | "1" | "on")
            ) {
                default_paragraph = Some(style_id.to_owned());
            }
        }
    }
    let paragraph_can_toggle = paragraph.values().any(|s| s.vanish == Some(true));
    if !paragraph_can_toggle && !character.values().any(|s| s.vanish == Some(true)) {
        return None;
    }
    Some(WordStyleVisibility {
        character,
        paragraph,
        default_paragraph,
        table_can_toggle,
        paragraph_can_toggle,
    })
}

impl WordStyleVisibility {
    fn is_run_hidden(&mut self, id: Option<&str>, ancestors: &mut [StackFrame]) -> bool {
        let character_toggles = match id {
            None => Some(false),
            Some(id) => word_style_toggled(&mut self.character, id),
        };
        let Some(character_toggles) = character_toggles else {
            return false;
        };
        if !character_toggles && !self.paragraph_can_toggle {
            return false;
        }
        if self.table_can_toggle && ancestors.iter().any(|a| a.node.name == "tbl") {
            return false;
        }
        let owner_idx = ancestors
            .iter()
            .rposition(|a| a.node.name == "p" && a.node.word_style_attrs.is_some());
        let paragraph_id = match owner_idx {
            Some(idx) => {
                let owner = &mut ancestors[idx].node;
                if let Some(cached) = &owner.word_paragraph_style {
                    cached.clone()
                } else {
                    let named = owner
                        .word_style_child("pPr")
                        .and_then(|p| p.word_style_child("pStyle"))
                        .and_then(|s| s.word_style_attr("val"));
                    let resolved = match named {
                        Some(n) if self.paragraph.contains_key(n) => Some(n.to_owned()),
                        _ => self.default_paragraph.clone(),
                    };
                    owner.word_paragraph_style = Some(resolved.clone());
                    resolved
                }
            }
            None => self.default_paragraph.clone(),
        };
        let paragraph_toggles = match paragraph_id.as_deref() {
            None => Some(false),
            Some(pid) => word_style_toggled(&mut self.paragraph, pid),
        };
        paragraph_toggles.is_some_and(|p| p != character_toggles)
    }
}

struct StackFrame {
    node: XmlNode,
    raw_name: String,
    raw_attrs: Vec<(String, String)>,
}

fn namespace_of<'a>(
    tag_name: &str,
    scope: &'a [StackFrame],
    extra: Option<&'a XmlNode>,
) -> Option<&'a str> {
    let binding = match tag_name.rfind(':') {
        None => "xmlns".to_owned(),
        Some(colon) => format!("xmlns:{}", &tag_name[..colon]),
    };
    if let Some(node) = extra
        && let Some(val) = node.attr(&binding)
    {
        return Some(val);
    }
    for frame in scope.iter().rev() {
        if let Some(val) = frame.node.attr(&binding) {
            return Some(val);
        }
    }
    None
}

fn odf_attribute<'a>(
    attributes: &'a [(String, String)],
    local_name: &str,
    scope: &'a [StackFrame],
    extra: Option<&'a XmlNode>,
    namespace: &str,
) -> Option<&'a str> {
    let suffix = format!(":{local_name}");
    attributes.iter().find_map(|(name, value)| {
        (name.ends_with(&suffix) && namespace_of(name, scope, extra) == Some(namespace))
            .then_some(value.as_str())
    })
}

fn is_hidden_odf_field(
    attributes: &[(String, String)],
    scope: &[StackFrame],
    extra: Option<&XmlNode>,
) -> bool {
    odf_attribute(attributes, "is-hidden", scope, extra, ODF_TEXT_NS)
        .is_some_and(|v| XML_SCHEMA_TRUE.is_match(v))
}

fn is_hidden_odf_section(
    tag_name: &str,
    attributes: &[(String, String)],
    scope: &[StackFrame],
    extra: Option<&XmlNode>,
) -> bool {
    namespace_of(tag_name, scope, extra) == Some(ODF_TEXT_NS)
        && attributes.iter().any(|(name, value)| {
            name.ends_with(":display")
                && XML_SCHEMA_NONE.is_match(value)
                && namespace_of(name, scope, extra) == Some(ODF_TEXT_NS)
        })
}

fn is_xhtml_element(
    tag_name: &str,
    scope: &[StackFrame],
    extra: Option<&XmlNode>,
    root_tag_name: Option<&str>,
) -> bool {
    let ns = namespace_of(tag_name, scope, extra);
    ns == Some("http://www.w3.org/1999/xhtml")
        || (ns.is_none() && !tag_name.contains(':') && root_tag_name == Some("html"))
}

fn has_important_display_none(style: &str) -> bool {
    if style.is_empty()
        || style.contains('\\')
        || !style.to_ascii_lowercase().contains("display")
        || !style.to_ascii_lowercase().contains("important")
    {
        return false;
    }
    // Strip CSS comments and quoted strings, matching documentTextWorker.ts.
    let bytes = style.as_bytes();
    let mut declarations = String::with_capacity(style.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < bytes.len() {
                i + 2
            } else {
                bytes.len()
            };
            declarations.push(' ');
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                if matches!(bytes[i], b'\n' | b'\r' | 0x0c) {
                    return false;
                }
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            declarations.push_str("\"\"");
        } else {
            let Some(ch) = style.get(i..).and_then(|rest| rest.chars().next()) else {
                return false;
            };
            declarations.push(ch);
            i += ch.len_utf8();
        }
    }
    if declarations
        .bytes()
        .any(|b| matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}'))
    {
        return false;
    }
    let mut hidden = false;
    for declaration in declarations.split(';') {
        if declaration.is_empty() {
            continue;
        }
        let Some(caps) = CSS_IMPORTANT_DECL.captures(declaration) else {
            continue;
        };
        let property = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let value = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if value.trim().is_empty() {
            continue;
        }
        hidden = property.eq_ignore_ascii_case("display") && CSS_NONE_VALUE.is_match(value);
    }
    hidden
}

fn collapse_odf_whitespace(paragraph: &mut XmlNode) {
    let mut after_space = true;
    let mut tail_path: Vec<usize> = Vec::new();
    let mut has_tail = false;

    fn visit(
        node: &mut XmlNode,
        after_space: &mut bool,
        path: &mut Vec<usize>,
        tail_path: &mut Vec<usize>,
        has_tail: &mut bool,
    ) {
        for index in 0..node.children.len() {
            match &mut node.children[index] {
                XmlChild::Node(child) => {
                    if is_hidden_tag(&child.name) {
                        continue;
                    }
                    if child.space_count.is_none()
                        && child.image_description.is_none()
                        && !matches!(child.name.as_str(), "tab" | "line-break" | "p" | "h")
                    {
                        path.push(index);
                        visit(child, after_space, path, tail_path, has_tail);
                        path.pop();
                    } else {
                        *after_space = false;
                        *has_tail = false;
                    }
                }
                XmlChild::Text(text) => {
                    let mut value = ODF_WS_RUN.replace_all(text, " ").into_owned();
                    if *after_space && value.starts_with(' ') {
                        value.remove(0);
                    }
                    if !value.is_empty() {
                        *after_space = value.ends_with(' ');
                        tail_path.clear();
                        tail_path.extend_from_slice(path);
                        tail_path.push(index);
                        *has_tail = true;
                    }
                    *text = value;
                }
            }
        }
    }

    let mut path = Vec::new();
    visit(
        paragraph,
        &mut after_space,
        &mut path,
        &mut tail_path,
        &mut has_tail,
    );
    if has_tail && after_space {
        let mut cursor = paragraph;
        for &idx in &tail_path[..tail_path.len() - 1] {
            if let XmlChild::Node(child) = &mut cursor.children[idx] {
                cursor = child;
            } else {
                return;
            }
        }
        if let Some(&last) = tail_path.last()
            && let XmlChild::Text(text) = &mut cursor.children[last]
            && text.ends_with(' ')
        {
            text.pop();
        }
    }
}

fn separate_ruby_readings(ruby: &mut XmlNode) {
    let mut visible_indices = Vec::new();
    for (idx, part) in ruby.children.iter().enumerate() {
        let keep = match part {
            XmlChild::Text(t) => !t.trim().is_empty(),
            XmlChild::Node(n) => !is_hidden_tag(&n.name) && (n.name != "rp" || n.has_text),
        };
        if keep {
            visible_indices.push(idx);
        }
    }
    let is_fallback = |idx: Option<usize>, children: &[XmlChild]| -> bool {
        idx.and_then(|i| children.get(i))
            .is_some_and(|part| matches!(part, XmlChild::Node(n) if n.name == "rp"))
    };
    let mut wrap = Vec::new();
    for (pos, &child_idx) in visible_indices.iter().enumerate() {
        if let XmlChild::Node(part) = &ruby.children[child_idx] {
            if part.name != "rt" || !part.has_text {
                continue;
            }
            let prev = pos
                .checked_sub(1)
                .and_then(|p| visible_indices.get(p).copied());
            let next = visible_indices.get(pos + 1).copied();
            if is_fallback(prev, &ruby.children) || is_fallback(next, &ruby.children) {
                continue;
            }
            wrap.push(child_idx);
        }
    }
    for idx in wrap {
        if let XmlChild::Node(part) = &mut ruby.children[idx] {
            part.children.insert(0, XmlChild::Text("(".to_owned()));
            part.children.push(XmlChild::Text(")".to_owned()));
        }
    }
}

pub fn word_skipped_columns(row: &XmlNode) -> usize {
    row.child_named("trPr")
        .and_then(|p| p.child_named("gridBefore"))
        .and_then(|g| g.attr("val"))
        .and_then(parse_js_int)
        .map(|n| n.max(0) as usize)
        .unwrap_or(0)
}

pub fn word_column_span(properties: Option<&XmlNode>) -> usize {
    properties
        .and_then(|p| p.child_named("gridSpan"))
        .and_then(|g| g.attr("val"))
        .and_then(parse_js_int)
        .map(|n| n.max(1) as usize)
        .unwrap_or(1)
}

/// JavaScript's `Number.parseInt(s, 10)`.
fn parse_js_int(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len == 0 {
        return None;
    }
    let val: i64 = rest[..digits_len].parse().ok()?;
    Some(if neg { -val } else { val })
}

fn mark_word_merge_continuations(table: &mut XmlNode) {
    let mut previous: HashMap<usize, usize> = HashMap::new();
    let mut current: HashMap<usize, usize> = HashMap::new();

    fn visit_rows(
        node: &mut XmlNode,
        previous: &mut HashMap<usize, usize>,
        current: &mut HashMap<usize, usize>,
    ) {
        for child in &mut node.children {
            let XmlChild::Node(child) = child else {
                continue;
            };
            if child.name == "tr" {
                let mut column = word_skipped_columns(child);
                let mut horizontal_merge = false;
                visit_cells(child, &mut column, &mut horizontal_merge, previous, current);
                previous.clear();
                std::mem::swap(previous, current);
            } else {
                visit_rows(child, previous, current);
            }
        }
    }

    fn visit_cells(
        node: &mut XmlNode,
        column: &mut usize,
        horizontal_merge: &mut bool,
        previous: &HashMap<usize, usize>,
        current: &mut HashMap<usize, usize>,
    ) {
        for child in &mut node.children {
            let XmlChild::Node(cell) = child else {
                continue;
            };
            if cell.name == "tc" {
                let span = word_column_span(cell.child_named("tcPr"));
                let vmerge_val = cell
                    .child_named("tcPr")
                    .and_then(|p| p.child_named("vMerge"))
                    .map(|m| {
                        m.attr("val")
                            .map(str::trim)
                            .unwrap_or("continue")
                            .to_owned()
                    });
                if let Some(value) = vmerge_val {
                    if value == "continue" && previous.get(column) == Some(&span) {
                        cell.word_merge_covered = true;
                    }
                    if value == "restart" || cell.word_merge_covered {
                        current.insert(*column, span);
                    }
                }
                match cell.word_horizontal_merge.as_deref() {
                    Some("continue") if *horizontal_merge => {
                        cell.word_merge_covered = true;
                    }
                    other => {
                        *horizontal_merge = other == Some("restart");
                    }
                }
                *column += span;
            } else {
                visit_cells(cell, column, horizontal_merge, previous, current);
            }
        }
    }

    visit_rows(table, &mut previous, &mut current);
}

fn has_inline_tab(node: &XmlNode, names: &[&str]) -> bool {
    !is_hidden_tag(&node.name)
        && (names.contains(&node.name.as_str())
            || node.child_nodes().any(|child| has_inline_tab(child, names)))
}

fn retain_compatibility_fallback(parent: &mut XmlNode, fallback: &XmlNode) -> bool {
    if parent.has_text_choice {
        parent.children.pop();
        return false;
    }
    if fallback.has_text || has_inline_tab(fallback, &["tab", "ptab"]) {
        parent.children.retain(|child| match child {
            XmlChild::Text(_) => true,
            XmlChild::Node(n) => n.name != "Choice" || !has_inline_tab(n, &["ptab"]),
        });
    }
    true
}

fn resolve_entity(entity: &str, epub: bool) -> Option<&'static str> {
    if epub {
        resolve_html5_entity(entity)
    } else {
        resolve_xml_entity(entity)
    }
}

fn decode_attrs(
    e: &BytesStart<'_>,
    decoder: quick_xml::Decoder,
    epub: bool,
) -> Result<Vec<(String, String)>, ExtractError> {
    let mut raw_attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| ExtractError::Message(err.to_string()))?;
        let key = decoder
            .decode(attr.key.as_ref())
            .map_err(|err| ExtractError::Message(err.to_string()))?
            .into_owned();
        let value = attr
            .decoded_and_normalized_value_with(
                quick_xml::XmlVersion::Implicit1_0,
                decoder,
                0,
                |ent| resolve_entity(ent, epub),
            )
            .map_err(|err| ExtractError::Message(err.to_string()))?
            .into_owned();
        if let Some((_, existing)) = raw_attrs.iter_mut().find(|(k, _)| *k == key) {
            *existing = value;
        } else {
            raw_attrs.push((key, value));
        }
    }
    Ok(raw_attrs)
}

#[allow(clippy::too_many_arguments)]
fn handle_open(
    raw_name: String,
    raw_attrs: Vec<(String, String)>,
    extension: &str,
    odf: bool,
    stack: &mut Vec<StackFrame>,
    root_tag_name: &mut Option<String>,
    nodes: &mut usize,
    word_styles: &mut Option<WordStylesMode<'_>>,
    odf_text_styles: &mut Option<&mut OdfTextStyles>,
) -> Result<(), ExtractError> {
    *nodes += 1;
    if *nodes > MAX_XML_NODES || stack.len() > MAX_XML_DEPTH {
        return Err(ExtractError::Truncation("XML structure limit"));
    }
    if root_tag_name.is_none() {
        *root_tag_name = Some(raw_name.clone());
    }
    let local_name = raw_name.rsplit(':').next().unwrap_or(&raw_name).to_owned();
    let mut node = XmlNode {
        name: local_name,
        ..XmlNode::default()
    };
    for (key, value) in &raw_attrs {
        let local = key.rsplit(':').next().unwrap_or(key);
        let skip_local = (extension == ".epub" && matches!(local, "colspan" | "rowspan" | "xmlns"))
            || ((odf || extension == ".docx") && local == "xmlns");
        node.set_attr(key.clone(), value.clone());
        if !skip_local {
            node.set_attr(local.to_owned(), value.clone());
        }
    }
    if extension == ".epub" && node.name == "table" {
        node.epub_table = true;
    }
    if odf && node.name == "s" {
        node.space_count = Some(repeat_count(node.attr("c"))?);
    }
    let parent_odf_span_hidden = stack.last().is_some_and(|p| p.node.odf_span_hidden);
    let parent_name_is_style = stack.last().is_some_and(|p| p.node.name == "style");

    stack.push(StackFrame {
        node,
        raw_name,
        raw_attrs,
    });

    // Work on the pushed frame (top of stack).
    let last_idx = stack.len() - 1;
    let tag_name_ref = stack[last_idx].raw_name.clone();
    let node_name = stack[last_idx].node.name.clone();

    if word_styles.is_some()
        && WORD_STYLE_ELEMENTS.contains(&node_name.as_str())
        && namespace_of(&tag_name_ref, stack, None)
            .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
    {
        let mut ws_attrs = Vec::new();
        let raw_attrs_snapshot = stack[last_idx].raw_attrs.clone();
        for (name, value) in raw_attrs_snapshot {
            if let Some(colon) = name.find(':') {
                let local = &name[colon + 1..];
                if WORD_STYLE_ATTRIBUTES.contains(&local)
                    && namespace_of(&name, stack, None)
                        .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
                {
                    if let Some((_, existing)) = ws_attrs.iter_mut().find(|(k, _)| k == local) {
                        *existing = value;
                    } else {
                        ws_attrs.push((local.to_owned(), value));
                    }
                }
            }
        }
        stack[last_idx].node.word_style_attrs = Some(ws_attrs);
    }

    if let Some(odf_styles) = odf_text_styles.as_deref_mut() {
        if parent_odf_span_hidden {
            stack[last_idx].node.odf_span_hidden = true;
        }
        if matches!(node_name.as_str(), "span" | "p" | "h") {
            let family = if node_name == "span" {
                &mut odf_styles.text
            } else {
                &mut odf_styles.paragraph
            };
            if family.common.len() + family.automatic.len() > 0
                && namespace_of(&tag_name_ref, stack, None) == Some(ODF_TEXT_NS)
            {
                let style_name = odf_attribute(
                    &stack[last_idx].raw_attrs,
                    "style-name",
                    stack,
                    None,
                    ODF_TEXT_NS,
                )
                .map(str::to_owned);
                if let Some(style_name) = style_name
                    && let Some(hidden) = odf_text_style_hidden(family, &style_name)
                {
                    stack[last_idx].node.odf_span_hidden = hidden;
                }
            }
        }
        if node_name == "text-properties"
            && parent_name_is_style
            && namespace_of(&tag_name_ref, stack, None) == Some(ODF_STYLE_NS)
        {
            let display = odf_attribute(
                &stack[last_idx].raw_attrs,
                "display",
                stack,
                None,
                ODF_TEXT_NS,
            )
            .map(|s| s.trim().to_owned());
            if let Some(d) = display.as_deref()
                && (d == "none" || d == "true")
            {
                stack[last_idx - 1].node.odf_style_hidden = Some(d == "none");
            }
        }
    }

    if odf
        && node_name == "text-box"
        && namespace_of(&tag_name_ref, stack, None) == Some(ODF_DRAW_NS)
    {
        stack[last_idx].node.odf_inline_paragraphs = true;
    }

    let anchor = if odf && namespace_of(&tag_name_ref, stack, None) == Some(ODF_DRAW_NS) {
        odf_attribute(
            &stack[last_idx].raw_attrs,
            "anchor-type",
            stack,
            None,
            ODF_TEXT_NS,
        )
        .map(|s| s.trim().to_owned())
    } else {
        None
    };
    if let Some(anchor) = anchor.as_deref() {
        if anchor == "as-char" {
            stack[last_idx].node.odf_inline_paragraphs = true;
        } else if !anchor.is_empty() {
            stack[last_idx].node.odf_floating = true;
        }
    }

    if extension == ".odt"
        && node_name == "hidden-paragraph"
        && namespace_of(&tag_name_ref, stack, None) == Some(ODF_TEXT_NS)
    {
        let hidden = is_hidden_odf_field(&stack[last_idx].raw_attrs, stack, None);
        if let Some(paragraph) = stack
            .iter_mut()
            .rev()
            .find(|a| a.node.name == "p" || a.node.name == "h")
            && paragraph.node.odf_paragraph_hidden != Some(false)
        {
            paragraph.node.odf_paragraph_hidden = Some(hidden);
        }
    }

    if extension == ".epub"
        && node_name == "semantics"
        && namespace_of(&tag_name_ref, stack, None) == Some(MATHML_NS)
    {
        stack[last_idx].node.mathml_first_child_seen = Some(false);
    }

    if extension == ".epub"
        && matches!(
            node_name.as_str(),
            "nav" | "main" | "details" | "summary" | "center"
        )
        && is_xhtml_element(&tag_name_ref, stack, None, root_tag_name.as_deref())
    {
        stack[last_idx].node.epub_block = true;
    }

    if matches!(node_name.as_str(), "AlternateContent" | "Choice")
        && namespace_of(&tag_name_ref, stack, None) == Some(MARKUP_COMPATIBILITY_NS)
    {
        stack[last_idx].node.markup_compatibility = true;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn handle_close(
    extension: &str,
    odf: bool,
    stack: &mut Vec<StackFrame>,
    root_tag_name: Option<&str>,
    word_styles: &mut Option<WordStylesMode<'_>>,
    odf_text_styles: &mut Option<&mut OdfTextStyles>,
) -> Result<(), ExtractError> {
    let frame = stack
        .pop()
        .filter(|_| !stack.is_empty())
        .ok_or_else(|| ExtractError::Message("Unexpected closing tag".into()))?;
    let mut node = frame.node;
    let raw_name = frame.raw_name;
    let raw_attrs = frame.raw_attrs;
    let parent_idx = stack.len() - 1;

    if extension == ".docx"
        && node.name == "hMerge"
        && stack[parent_idx].node.name == "tcPr"
        && namespace_of(&raw_name, stack, Some(&node))
            .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
    {
        let value = raw_attrs.iter().find_map(|(name, val)| {
            (name.ends_with(":val")
                && namespace_of(name, stack, Some(&node))
                    .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns)))
            .then_some(val.trim().to_owned())
        });
        if stack[parent_idx].node.word_horizontal_merge.is_none() {
            stack[parent_idx].node.word_horizontal_merge =
                Some(value.unwrap_or_else(|| "continue".to_owned()));
        }
    }
    if extension == ".docx"
        && node.word_horizontal_merge.is_some()
        && stack[parent_idx].node.name == "tc"
        && namespace_of(&raw_name, stack, Some(&node))
            .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
    {
        if stack[parent_idx].node.word_horizontal_merge.is_none() {
            stack[parent_idx].node.word_horizontal_merge = node.word_horizontal_merge.clone();
        }
        if let Some(table) = stack.iter_mut().rev().find(|a| a.node.name == "tbl") {
            table.node.word_merge_table = true;
        }
    }
    if extension == ".docx"
        && node.name == "vMerge"
        && stack[parent_idx].node.name == "tcPr"
        && let Some(table) = stack.iter_mut().rev().find(|a| a.node.name == "tbl")
    {
        table.node.word_merge_table = true;
    }
    if node.word_merge_table {
        mark_word_merge_continuations(&mut node);
    }

    if let Some(odf_styles) = odf_text_styles.as_deref_mut()
        && node.name == "style"
        && matches!(
            stack[parent_idx].node.name.as_str(),
            "styles" | "automatic-styles"
        )
    {
        let family = odf_attribute(&raw_attrs, "family", stack, Some(&node), ODF_STYLE_NS);
        if namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_STYLE_NS)
            && matches!(family, Some("text" | "paragraph"))
            && let Some(name) = odf_attribute(&raw_attrs, "name", stack, Some(&node), ODF_STYLE_NS)
        {
            let parent_style = odf_attribute(
                &raw_attrs,
                "parent-style-name",
                stack,
                Some(&node),
                ODF_STYLE_NS,
            )
            .map(str::to_owned);
            let fam = if family == Some("text") {
                &mut odf_styles.text
            } else {
                &mut odf_styles.paragraph
            };
            let map = if stack[parent_idx].node.name == "styles" {
                &mut fam.common
            } else {
                &mut fam.automatic
            };
            map.insert(
                name.to_owned(),
                OdfTextStyle {
                    parent: parent_style,
                    hidden: node.odf_style_hidden,
                    resolved: None,
                },
            );
        }
    }

    let is_odf_hidden_text = extension == ".odt"
        && node.name == "hidden-text"
        && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_TEXT_NS);

    if extension == ".pptx" && node.name == "cNvPr" {
        let hidden = raw_attrs
            .iter()
            .find(|(k, _)| k == "hidden")
            .map(|(_, v)| v.trim());
        if matches!(hidden, Some("true" | "1"))
            && stack.len() >= 2
            && pptx_drawing_properties(&stack[parent_idx - 1].node.name)
                == Some(stack[parent_idx].node.name.as_str())
            && namespace_of(&raw_name, stack, Some(&node))
                .is_some_and(|ns| PRESENTATIONML_NAMESPACES.contains(&ns))
        {
            stack[parent_idx - 1].node.pptx_hidden = true;
        }
    }

    if extension == ".docx"
        && node.name == "docPr"
        && matches!(stack[parent_idx].node.name.as_str(), "anchor" | "inline")
        && raw_attrs
            .iter()
            .find(|(k, _)| k == "hidden")
            .is_some_and(|(_, v)| matches!(v.trim(), "true" | "1"))
        && namespace_of(&raw_name, stack, Some(&node))
            .is_some_and(|ns| WORD_DRAWING_NAMESPACES.contains(&ns))
    {
        stack[parent_idx].node.docx_hidden = true;
    }

    if extension == ".docx"
        && node.name == "outlineLvl"
        && stack[parent_idx].node.name == "pPr"
        && stack.len() >= 2
        && let Some(val) = node.attr("val")
        && OUTLINE_INT.is_match(val)
        && let Ok(outline) = val.trim().parse::<i64>()
        && (0..=9).contains(&outline)
        && matches!(stack[parent_idx - 1].node.name.as_str(), "p" | "style")
    {
        stack[parent_idx - 1].node.word_outline_heading_level = Some(if outline == 9 {
            0
        } else {
            (outline + 1) as usize
        });
    }

    let is_mathml_alternative = stack[parent_idx].node.mathml_first_child_seen == Some(true);
    if stack[parent_idx].node.mathml_first_child_seen == Some(false) {
        stack[parent_idx].node.mathml_first_child_seen = Some(true);
    }

    let mut word_run_hidden = false;
    if extension == ".docx" && node.name == "r" {
        let direct = node
            .child_nodes()
            .filter(|c| c.name == "rPr")
            .flat_map(|c| c.child_nodes())
            .find(|p| p.name == "vanish")
            .and_then(|p| word_vanish(&p.attrs));
        word_run_hidden = match direct {
            Some(v) => v,
            None => {
                if let Some(WordStylesMode::Runtime(vis)) = word_styles.as_mut()
                    && namespace_of(&raw_name, stack, Some(&node))
                        .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
                {
                    let style_id = node
                        .word_style_child("rPr")
                        .and_then(|r| r.word_style_child("rStyle"))
                        .and_then(|s| s.word_style_attr("val"))
                        .map(str::to_owned);
                    vis.is_run_hidden(style_id.as_deref(), stack)
                } else {
                    false
                }
            }
        };
    }

    let is_compatibility_choice = node.name == "Choice"
        && node.markup_compatibility
        && stack[parent_idx].node.name == "AlternateContent"
        && stack[parent_idx].node.markup_compatibility;

    if odf && matches!(node.name.as_str(), "p" | "h") {
        collapse_odf_whitespace(&mut node);
    }
    if node.docx_hidden {
        stack[parent_idx].node.docx_hidden_content = true;
    }

    let epub_root_is_html = stack
        .get(1)
        .map(|f| f.node.name.as_str())
        .unwrap_or(node.name.as_str())
        == "html";
    let epub_hidden_attr = raw_attrs
        .iter()
        .find(|(k, _)| k == "hidden")
        .is_some_and(|(_, v)| !v.eq_ignore_ascii_case("until-found"));
    let epub_style_hidden = raw_attrs
        .iter()
        .find(|(k, _)| k == "style")
        .is_some_and(|(_, v)| has_important_display_none(v));

    let should_drop = node.pptx_hidden
        || node.docx_hidden
        || (node.odf_span_hidden && node.children.is_empty())
        || (node.odf_paragraph_hidden == Some(true)
            && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_TEXT_NS))
        || is_mathml_alternative
        || (extension == ".epub"
            && node.name == "template"
            && is_xhtml_element(&raw_name, stack, Some(&node), root_tag_name))
        || (extension == ".epub"
            && node.name == "metadata"
            && namespace_of(&raw_name, stack, Some(&node)) == Some(SVG_NS))
        || (extension == ".epub" && epub_root_is_html && (epub_hidden_attr || epub_style_hidden))
        || (extension == ".docx" && node.name == "del")
        || word_run_hidden
        || (odf && node.name == "annotation" && stack[parent_idx].node.name != "semantics")
        || (odf
            && odf_attribute(&raw_attrs, "display", stack, Some(&node), ODF_DRAW_OOO_NS)
                .is_some_and(|v| XML_SCHEMA_NONE.is_match(v)))
        || (is_odf_hidden_text && is_hidden_odf_field(&raw_attrs, stack, Some(&node)))
        || (extension == ".odt"
            && node.name == "section"
            && is_hidden_odf_section(&raw_name, &raw_attrs, stack, Some(&node)))
        || (extension == ".pptx"
            && node.name == "timing"
            && stack.iter().all(|a| {
                matches!(
                    a.node.name.as_str(),
                    "root" | "sld" | "AlternateContent" | "Choice" | "Fallback"
                )
            }))
        || (extension == ".odp"
            && node.name == "page-thumbnail"
            && stack.iter().any(|a| a.node.name == "notes"))
        || (extension == ".ods"
            && stack.iter().any(|a| a.node.name == "table-cell")
            && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_DRAW_NS))
        || (is_compatibility_choice && stack[parent_idx].node.has_selected_choice);

    if should_drop {
        return Ok(());
    }

    if extension == ".docx"
        && node.name == "ruby"
        && namespace_of(&raw_name, stack, Some(&node))
            .is_some_and(|ns| WORDPROCESSINGML_NAMESPACES.contains(&ns))
    {
        let base = node.child_named("rubyBase").cloned();
        let reading = node.child_named("rt").cloned();
        if let (Some(base), Some(reading)) = (base, reading)
            && base.has_text
            && reading.has_text
        {
            node.children = vec![
                XmlChild::Node(base),
                XmlChild::Text("(".to_owned()),
                XmlChild::Node(reading),
                XmlChild::Text(")".to_owned()),
            ];
        }
    }

    if extension == ".odt"
        && node.name == "note"
        && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_TEXT_NS)
    {
        let citation = node.child_named("note-citation").cloned();
        let body = node.child_named("note-body").cloned();
        if let (Some(citation), Some(mut body)) = (citation, body)
            && citation.has_text
            && body.has_text
        {
            body.odf_inline_paragraphs = true;
            node.children = vec![
                XmlChild::Text("[".to_owned()),
                XmlChild::Node(citation),
                XmlChild::Text(": ".to_owned()),
                XmlChild::Node(body),
                XmlChild::Text("]".to_owned()),
            ];
        }
    }

    if is_odf_hidden_text && !node.odf_span_hidden {
        let value = odf_attribute(&raw_attrs, "string-value", stack, Some(&node), ODF_TEXT_NS)
            .map(str::to_owned);
        if let Some(value) = value {
            node.has_text = !value.trim().is_empty();
            node.children = vec![XmlChild::Text(value)];
        }
    }

    if odf
        && node.name == "ruby"
        && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_TEXT_NS)
    {
        let base = node.child_named("ruby-base").cloned();
        let reading = node.child_named("ruby-text").cloned();
        if let (Some(base), Some(reading)) = (base, reading)
            && base.has_text
            && reading.has_text
        {
            node.children = vec![
                XmlChild::Node(base),
                XmlChild::Text("(".to_owned()),
                XmlChild::Node(reading),
                XmlChild::Text(")".to_owned()),
            ];
        }
    }

    if extension == ".epub"
        && node.name == "ruby"
        && stack.get(1).is_some_and(|f| f.node.name == "html")
    {
        separate_ruby_readings(&mut node);
    }

    if extension == ".epub"
        && node.name == "img"
        && stack.get(1).is_some_and(|f| f.node.name == "html")
        && let Some((_, alt)) = raw_attrs.iter().find(|(k, _)| k == "alt")
        && !alt.trim().is_empty()
        && !raw_attrs
            .iter()
            .find(|(k, _)| k == "style")
            .is_some_and(|(_, s)| CSS_DISPLAY_NONE.is_match(s))
    {
        node.image_description = Some(alt.clone());
        node.has_text = true;
    }

    if odf
        && node.name != "page"
        && namespace_of(&raw_name, stack, Some(&node)) == Some(ODF_DRAW_NS)
    {
        let mut first_label_idx: Option<usize> = None;
        let mut label_parts = Vec::new();
        for (idx, child) in node.children.iter().enumerate() {
            if let XmlChild::Node(c) = child
                && matches!(c.name.as_str(), "title" | "desc")
            {
                if first_label_idx.is_none() {
                    first_label_idx = Some(idx);
                }
                let text: String = c
                    .children
                    .iter()
                    .filter_map(|p| match p {
                        XmlChild::Text(t) => Some(t.as_str()),
                        XmlChild::Node(_) => None,
                    })
                    .collect();
                label_parts.push(text);
            }
        }
        let joined = label_parts.join(" ");
        let description: String = joined.split_whitespace().collect::<Vec<_>>().join(" ");
        if !description.is_empty()
            && let Some(first_idx) = first_label_idx
        {
            let alt_node = XmlNode {
                name: "desc".to_owned(),
                image_description: Some(description),
                has_text: true,
                ..XmlNode::default()
            };
            let mut replaced = Vec::with_capacity(node.children.len());
            for (idx, child) in node.children.into_iter().enumerate() {
                let is_label = matches!(&child, XmlChild::Node(c) if matches!(c.name.as_str(), "title" | "desc"));
                if !is_label {
                    replaced.push(child);
                } else if idx == first_idx {
                    replaced.push(XmlChild::Node(alt_node.clone()));
                }
            }
            node.children = replaced;
        }
    }

    let has_content = node.has_text || node.name == "noBreakHyphen";
    let docx_hidden_content = node.docx_hidden_content;
    let is_choice = node.name == "Choice";
    let is_hidden = is_hidden_tag(&node.name);
    let is_fallback = node.name == "Fallback";

    // Push node onto parent before running Fallback / Choice filters.
    stack[parent_idx].node.children.push(XmlChild::Node(node));

    if is_fallback {
        let fallback_ref = match stack[parent_idx].node.children.last() {
            Some(XmlChild::Node(n)) => n.clone(),
            _ => unreachable!(),
        };
        if !retain_compatibility_fallback(&mut stack[parent_idx].node, &fallback_ref) {
            return Ok(());
        }
    }

    if is_hidden || (!has_content && !docx_hidden_content) {
        return Ok(());
    }
    if has_content {
        stack[parent_idx].node.has_text = true;
    }
    if docx_hidden_content {
        stack[parent_idx].node.docx_hidden_content = true;
    }
    if is_choice {
        stack[parent_idx].node.has_text_choice = true;
    }
    if is_compatibility_choice {
        stack[parent_idx].node.has_selected_choice = true;
        let last_pos = stack[parent_idx].node.children.len() - 1;
        let mut idx = 0;
        stack[parent_idx].node.children.retain(|child| {
            let keep = idx == last_pos
                || match child {
                    XmlChild::Text(_) => true,
                    XmlChild::Node(n) => !(n.name == "Choice" && n.markup_compatibility),
                };
            idx += 1;
            keep
        });
    }

    Ok(())
}

fn push_text(stack: &mut [StackFrame], value: &str, coalesce: bool) {
    let Some(top) = stack.last_mut() else {
        return;
    };
    if top.node.odf_span_hidden {
        return;
    }
    if !value.trim().is_empty() {
        top.node.has_text = true;
    }
    if coalesce && let Some(XmlChild::Text(existing)) = top.node.children.last_mut() {
        existing.push_str(value);
        return;
    }
    top.node.children.push(XmlChild::Text(value.to_owned()));
}

pub fn parse_xml(
    source: &str,
    extension: &str,
    mut word_styles: Option<WordStylesMode<'_>>,
    mut odf_text_styles: Option<&mut OdfTextStyles>,
    cancelled: &AtomicBool,
) -> Result<XmlNode, ExtractError> {
    let odf = matches!(extension, ".odt" | ".ods" | ".odp");
    let epub = extension == ".epub";
    let mut stack = vec![StackFrame {
        node: XmlNode::root(),
        raw_name: "root".to_owned(),
        raw_attrs: Vec::new(),
    }];
    let mut root_tag_name: Option<String> = None;
    let mut nodes: usize = 0;
    let mut reader = Reader::from_str(source);
    let mut events_seen: usize = 0;

    loop {
        events_seen += 1;
        if events_seen.is_multiple_of(1024) {
            check_cancelled(cancelled)?;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let decoder = reader.decoder();
                let raw_name = decoder
                    .decode(e.name().as_ref())
                    .map_err(|err| ExtractError::Message(err.to_string()))?
                    .into_owned();
                let raw_attrs = decode_attrs(&e, decoder, epub)?;
                handle_open(
                    raw_name,
                    raw_attrs,
                    extension,
                    odf,
                    &mut stack,
                    &mut root_tag_name,
                    &mut nodes,
                    &mut word_styles,
                    &mut odf_text_styles,
                )?;
            }
            Ok(Event::Empty(e)) => {
                let decoder = reader.decoder();
                let raw_name = decoder
                    .decode(e.name().as_ref())
                    .map_err(|err| ExtractError::Message(err.to_string()))?
                    .into_owned();
                let raw_attrs = decode_attrs(&e, decoder, epub)?;
                handle_open(
                    raw_name,
                    raw_attrs,
                    extension,
                    odf,
                    &mut stack,
                    &mut root_tag_name,
                    &mut nodes,
                    &mut word_styles,
                    &mut odf_text_styles,
                )?;
                handle_close(
                    extension,
                    odf,
                    &mut stack,
                    root_tag_name.as_deref(),
                    &mut word_styles,
                    &mut odf_text_styles,
                )?;
            }
            Ok(Event::End(_)) => {
                handle_close(
                    extension,
                    odf,
                    &mut stack,
                    root_tag_name.as_deref(),
                    &mut word_styles,
                    &mut odf_text_styles,
                )?;
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .xml10_content()
                    .map_err(|err| ExtractError::Message(err.to_string()))?;
                push_text(&mut stack, &text, true);
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(ch) = e
                    .resolve_char_ref()
                    .map_err(|err| ExtractError::Message(err.to_string()))?
                {
                    let mut buf = [0u8; 4];
                    push_text(&mut stack, ch.encode_utf8(&mut buf), true);
                } else {
                    let name = e
                        .decode()
                        .map_err(|err| ExtractError::Message(err.to_string()))?;
                    let resolved = resolve_entity(&name, epub).ok_or_else(|| {
                        ExtractError::Message(format!("Undefined entity: &{name};"))
                    })?;
                    push_text(&mut stack, resolved, true);
                }
            }
            Ok(Event::CData(e)) => {
                let text = e
                    .xml10_content()
                    .map_err(|err| ExtractError::Message(err.to_string()))?;
                push_text(&mut stack, &text, false);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => return Err(ExtractError::Message(err.to_string())),
        }
    }

    if stack.len() > 1 {
        return Err(ExtractError::Message("Unclosed XML tag".into()));
    }
    stack
        .pop()
        .map(|frame| frame.node)
        .ok_or_else(|| ExtractError::Message("Missing XML root".into()))
}

fn decode_xml_bytes(data: &[u8]) -> String {
    let encoding = if data.len() >= 2
        && ((data[0] == 0xff && data[1] == 0xfe) || (data[0] == 0x3c && data[1] == 0))
    {
        encoding_rs::UTF_16LE
    } else if data.len() >= 2
        && ((data[0] == 0xfe && data[1] == 0xff) || (data[0] == 0 && data[1] == 0x3c))
    {
        encoding_rs::UTF_16BE
    } else {
        encoding_rs::UTF_8
    };
    encoding.decode(data).0.into_owned()
}

fn validate_strict_filename(name: &str) -> Result<(), ExtractError> {
    if name.starts_with('/') || name.contains('\\') {
        return Err(ExtractError::Message("Invalid archive entry path".into()));
    }
    for segment in name.split('/') {
        if segment == ".." {
            return Err(ExtractError::Message("Invalid archive entry path".into()));
        }
    }
    Ok(())
}

pub fn read_archive(
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<Vec<(String, String)>, ExtractError> {
    let file = std::fs::File::open(path).map_err(|err| ExtractError::Message(err.to_string()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|err| ExtractError::Message(err.to_string()))?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(ExtractError::Truncation("Archive limit"));
    }
    let mut files = Vec::new();
    let mut expanded: usize = 0;
    for index in 0..archive.len() {
        check_cancelled(cancelled)?;
        if index >= MAX_ARCHIVE_ENTRIES {
            return Err(ExtractError::Truncation("Archive limit"));
        }
        let mut entry = match archive.by_index(index) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::UnsupportedArchive(msg))
                if msg.to_ascii_lowercase().contains("password") =>
            {
                return Err(ExtractError::Message("Encrypted archive".into()));
            }
            Err(err) => return Err(ExtractError::Message(err.to_string())),
        };
        if entry.encrypted() {
            return Err(ExtractError::Message("Encrypted archive".into()));
        }
        let file_name = entry
            .name()
            .map_err(|err| ExtractError::Message(err.to_string()))?
            .into_owned();
        validate_strict_filename(&file_name)?;
        if !ARCHIVE_ENTRY_EXT.is_match(&file_name) {
            continue;
        }
        let uncompressed = entry.size();
        let compressed = entry.compressed_size();
        let ratio_limit = 1024u64.max(compressed.saturating_mul(200));
        if uncompressed > MAX_EXPANDED as u64 || uncompressed > ratio_limit {
            return Err(ExtractError::Truncation("Archive limit"));
        }
        expanded = expanded.saturating_add(uncompressed as usize);
        if expanded > MAX_EXPANDED {
            return Err(ExtractError::Truncation("Expanded byte limit"));
        }
        let mut buf = Vec::with_capacity((uncompressed as usize).min(64 * 1024));
        let mut chunk = [0u8; 16 * 1024];
        loop {
            check_cancelled(cancelled)?;
            let read = entry
                .read(&mut chunk)
                .map_err(|err| ExtractError::Message(err.to_string()))?;
            if read == 0 {
                break;
            }
            if buf.len() + read > uncompressed as usize || buf.len() + read > MAX_EXPANDED {
                return Err(ExtractError::Truncation("Entry byte limit"));
            }
            buf.extend_from_slice(&chunk[..read]);
        }
        if buf.len() as u64 != uncompressed {
            return Err(ExtractError::Message("Archive entry size mismatch".into()));
        }
        let decoded = decode_xml_bytes(&buf);
        if let Some((_, existing)) = files.iter_mut().find(|(k, _)| *k == file_name) {
            *existing = decoded;
        } else {
            files.push((file_name, decoded));
        }
    }
    Ok(files)
}

#[cfg(test)]
#[test]
fn truncated_xml_does_not_affect_the_next_document() {
    let cancelled = AtomicBool::new(false);
    let parse = |text| parse_xml(text, ".docx", None, None, &cancelled);
    assert!(parse("<p><t>partial").is_err());
    assert!(parse("</p>").is_err());
    assert_eq!(
        parse("<p>한글</p>")
            .unwrap()
            .child_nodes()
            .next()
            .unwrap()
            .name,
        "p"
    );
}

#[cfg(test)]
#[test]
fn fixed_patterns_compile() {
    LazyLock::force(&XML_SCHEMA_TRUE);
    LazyLock::force(&XML_SCHEMA_NONE);
    LazyLock::force(&ODF_WS_RUN);
    LazyLock::force(&REPEAT_COUNT);
    LazyLock::force(&OUTLINE_INT);
    LazyLock::force(&CSS_DISPLAY_NONE);
    LazyLock::force(&CSS_IMPORTANT_DECL);
    LazyLock::force(&CSS_NONE_VALUE);
    LazyLock::force(&ARCHIVE_ENTRY_EXT);
}
