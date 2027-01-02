//! Office Open XML (`.docx`, `.xlsx`, `.pptx`), OpenDocument (`.odt`, `.ods`, `.odp`),
//! and `.epub` extractors, ported from `upstream/apps/server/src/provider/documentTextWorker.ts`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

use regex::Regex;

use super::xml::{
    ExtractError, OdfStyleFamily, OdfTextStyles, WordStyleVisibility, WordStylesMode, XmlChild,
    XmlNode, check_cancelled, is_hidden_tag, is_xml_schema_true, parse_xml, read_archive,
    repeat_count, word_column_span, word_skipped_columns, word_style_visibility,
};
use super::{MAX_OUTPUT, Sink, TextPart};

#[expect(
    clippy::expect_used,
    reason = "both fixed escape alternatives use four hexadecimal digits"
)]
static XSTRING_ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"_x005[Ff]_(x[0-9A-Fa-f]{4}_)|_x([0-9A-Fa-f]{4})_")
        .expect("valid xstring escape regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed integer pattern uses an optional sign and ASCII digit class"
)]
static NUM_FMT_INT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\r ]*[+-]?[0-9]+[\t\n\r ]*$").expect("valid num fmt int regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed Heading capture is a single digit from 1 to 6"
)]
static HEADING_STYLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Heading([1-6])$").expect("valid heading style regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed heading name captures one digit from 1 to 6"
)]
static HEADING_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^heading ([1-6])$").expect("valid heading name regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed span pattern captures ASCII digits after an optional literal plus"
)]
static EPUB_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\t\n\f\r ]*\+?([0-9]+)").expect("valid epub span regex"));
#[expect(
    clippy::expect_used,
    reason = "the fixed date flag matches the literals 1 and true with ASCII whitespace"
)]
static DATE_1904: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[ \t\r\n]*(?:1|true)[ \t\r\n]*$").expect("valid date 1904 regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed column pattern repeats the ASCII uppercase range"
)]
static CELL_COL_LETTERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]+").expect("valid cell col letters regex"));

const NOTES_PAGE_PLACEHOLDERS: &[&str] = &["sldImg", "sldNum", "dt", "hdr", "ftr"];

fn posix_dirname(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.starts_with('/') { "/" } else { "." };
    }
    match trimmed.rfind('/') {
        None => ".",
        Some(0) => "/",
        Some(idx) => {
            let dir = trimmed[..idx].trim_end_matches('/');
            if dir.is_empty() { "/" } else { dir }
        }
    }
}

fn posix_basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "";
    }
    match trimmed.rfind('/') {
        None => trimmed,
        Some(idx) => &trimmed[idx + 1..],
    }
}

fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing_slash = path.ends_with('/') && path.len() > 1;
    let mut parts: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            if let Some(&last) = parts.last()
                && last != ".."
            {
                parts.pop();
                continue;
            }
            if !absolute {
                parts.push("..");
            }
        } else {
            parts.push(segment);
        }
    }
    let mut out = if absolute {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    };
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn posix_join(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        ".".to_owned()
    } else {
        posix_normalize(&joined)
    }
}

fn posix_resolve(base: &str, target: &str) -> String {
    if target.starts_with('/') {
        posix_normalize(target)
    } else {
        posix_normalize(&format!("{base}/{target}"))
    }
}

fn part_rels(name: &str) -> String {
    posix_join(&[
        posix_dirname(name),
        "_rels",
        &format!("{}.rels", posix_basename(name)),
    ])
}

fn fold_ascii(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Decodes ST_Xstring `_xHHHH_` escapes in one pass, combining UTF-16 surrogate pairs.
pub fn decode_xstring(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut last = 0;
    let mut pending_high: Option<u16> = None;

    let flush_high = |out: &mut String, pending: &mut Option<u16>| {
        if pending.take().is_some() {
            out.push('\u{FFFD}');
        }
    };

    for caps in XSTRING_ESCAPE.captures_iter(value) {
        #[expect(
            clippy::expect_used,
            reason = "captures_iter only yields matches and group zero is the whole match"
        )]
        let m = caps.get(0).expect("whole XString escape");
        if m.start() > last {
            flush_high(&mut out, &mut pending_high);
            out.push_str(&value[last..m.start()]);
        }
        if let Some(lit) = caps.get(1) {
            flush_high(&mut out, &mut pending_high);
            out.push('_');
            out.push_str(lit.as_str());
        } else if let Some(hex) = caps.get(2) {
            let unit = u16::from_str_radix(hex.as_str(), 16).unwrap_or(0xFFFD);
            if (0xD800..=0xDBFF).contains(&unit) {
                flush_high(&mut out, &mut pending_high);
                pending_high = Some(unit);
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                if let Some(hi) = pending_high.take() {
                    let cp = 0x10000 + (((hi as u32) - 0xD800) << 10) + ((unit as u32) - 0xDC00);
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                } else {
                    out.push('\u{FFFD}');
                }
            } else {
                flush_high(&mut out, &mut pending_high);
                out.push(char::from_u32(unit as u32).unwrap_or('\u{FFFD}'));
            }
        }
        last = m.end();
    }
    if last < value.len() {
        flush_high(&mut out, &mut pending_high);
        out.push_str(&value[last..]);
    }
    flush_high(&mut out, &mut pending_high);
    out
}

fn normalize_number_format_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    if !NUM_FMT_INT.is_match(value) {
        return Some(value.to_owned());
    }
    if let Ok(id) = value.trim().parse::<i64>()
        && (0..=0xffff_ffff).contains(&id)
    {
        return Some(id.to_string());
    }
    Some(value.to_owned())
}

fn collect_all<'a>(node: &'a XmlNode, names: &[&str], skip: &[&str], out: &mut Vec<&'a XmlNode>) {
    for child in node.child_nodes() {
        if names.contains(&child.name.as_str()) {
            out.push(child);
        } else if !skip.contains(&child.name.as_str()) {
            collect_all(child, names, skip, out);
        }
    }
}

fn find_first<'a>(node: &'a XmlNode, names: &[&str], skip: &[&str]) -> Option<&'a XmlNode> {
    for child in node.child_nodes() {
        if names.contains(&child.name.as_str()) {
            return Some(child);
        }
        if !skip.contains(&child.name.as_str())
            && let Some(found) = find_first(child, names, skip)
        {
            return Some(found);
        }
    }
    None
}

fn visit_all_mut<F>(node: &mut XmlNode, name: &str, skip: &[&str], f: &mut F)
where
    F: FnMut(&mut XmlNode),
{
    for child in &mut node.children {
        if let XmlChild::Node(child) = child {
            if child.name == name {
                f(child);
            } else if !skip.contains(&child.name.as_str()) {
                visit_all_mut(child, name, skip, f);
            }
        }
    }
}

fn xstring_chunks(node: &XmlNode, out: &mut Vec<String>) {
    if is_hidden_tag(&node.name) {
        return;
    }
    if node.name != "t" && node.name != "v" {
        for child in node.child_nodes() {
            xstring_chunks(child, out);
        }
        return;
    }
    let joined: String = node
        .children
        .iter()
        .filter_map(|c| match c {
            XmlChild::Text(t) => Some(t.as_str()),
            XmlChild::Node(_) => None,
        })
        .collect();
    out.push(decode_xstring(&joined));
}

fn has_xstring_text(node: &XmlNode) -> bool {
    let mut chunks = Vec::new();
    xstring_chunks(node, &mut chunks);
    chunks.iter().any(|v| !v.trim().is_empty())
}

fn is_notes_page_placeholder(node: &XmlNode) -> bool {
    node.name == "sp"
        && find_first(node, &["ph"], &[])
            .and_then(|ph| ph.attr("type"))
            .is_some_and(|t| NOTES_PAGE_PLACEHOLDERS.contains(&t))
}

fn without_notes_page_placeholders(node: &XmlNode) -> XmlNode {
    let mut cloned = node.clone();
    cloned.children = node
        .children
        .iter()
        .filter_map(|child| match child {
            XmlChild::Text(t) => Some(XmlChild::Text(t.clone())),
            XmlChild::Node(n) => (!is_notes_page_placeholder(n))
                .then(|| XmlChild::Node(without_notes_page_placeholders(n))),
        })
        .collect();
    cloned
}

fn odf_value(cell: &XmlNode) -> String {
    let value_type = cell
        .attr("office:value-type")
        .or_else(|| cell.attr("value-type"));
    let attr = |name: &str| {
        cell.attr(&format!("office:{name}"))
            .or_else(|| cell.attr(name))
            .unwrap_or("")
    };
    match value_type {
        Some("void") => String::new(),
        Some("string") => attr("string-value").to_owned(),
        Some("boolean") => attr("boolean-value").to_owned(),
        Some("date") => attr("date-value").to_owned(),
        Some("time") => attr("time-value").to_owned(),
        Some("currency") => {
            let v = attr("value");
            if v.trim().is_empty() {
                String::new()
            } else {
                format!("{v} {}", attr("currency")).trim().to_owned()
            }
        }
        Some("percentage") => {
            let v = attr("value");
            if v.trim().is_empty() {
                String::new()
            } else {
                format!("{v} [ODF value-type=percentage]")
            }
        }
        _ => attr("value").to_owned(),
    }
}

fn drawing_merge_covered(cell: &XmlNode) -> bool {
    cell.name == "tc"
        && [cell.attr("hMerge"), cell.attr("vMerge")]
            .into_iter()
            .flatten()
            .any(is_xml_schema_true)
}

fn is_covered(cell: &XmlNode) -> bool {
    cell.name == "covered-table-cell" || cell.word_merge_covered || drawing_merge_covered(cell)
}

fn has_cell_text(cell: &XmlNode) -> bool {
    if is_covered(cell) {
        return false;
    }
    if cell.image_description.is_some()
        || !odf_value(cell).trim().is_empty()
        || cell.name == "noBreakHyphen"
    {
        return true;
    }
    if is_hidden_tag(&cell.name) || cell.space_count.is_some() {
        return false;
    }
    cell.children.iter().any(|child| match child {
        XmlChild::Text(t) => !t.trim().is_empty(),
        XmlChild::Node(n) => has_cell_text(n),
    })
}

fn epub_span(value: Option<&str>) -> usize {
    let Some(value) = value else {
        return 1;
    };
    EPUB_SPAN
        .captures(value)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<usize>().ok())
        .unwrap_or(1)
}

fn slide_relationship_id<'a>(
    slide: &'a XmlNode,
    inherited: &'a HashMap<String, String>,
) -> Option<&'a str> {
    for (name, value) in &slide.attrs {
        let Some(prefix) = name.strip_suffix(":id") else {
            continue;
        };
        let binding = format!("xmlns:{prefix}");
        let ns = slide
            .attr(&binding)
            .or_else(|| inherited.get(&binding).map(String::as_str));
        if matches!(
            ns,
            Some(
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                    | "http://purl.oclc.org/ooxml/officeDocument/relationships"
            )
        ) {
            return Some(value.as_str());
        }
    }
    slide.attr("r:id").or_else(|| slide.attr("id"))
}

fn word_note_paragraphs<'a>(node: &'a XmlNode, out: &mut Vec<&'a XmlNode>) {
    for child in node.child_nodes() {
        if child.word_merge_covered {
            continue;
        }
        if child.name == "p" {
            out.push(child);
        } else {
            word_note_paragraphs(child, out);
        }
    }
}

fn collect_note_paragraph_text(node: &XmlNode, out: &mut String) -> Result<(), ExtractError> {
    if is_hidden_tag(&node.name) {
        return Ok(());
    }
    if node.image_description.is_some() {
        return Ok(());
    }
    if node.name == "txbxContent" || node.odf_floating {
        collect_note_paragraphs_as_strings(node, out)?;
        return Ok(());
    }
    if node.odf_inline_paragraphs {
        let mut seen = false;
        for child in &node.children {
            match child {
                XmlChild::Text(t) => out.push_str(t),
                XmlChild::Node(c) => {
                    if matches!(c.name.as_str(), "p" | "h") {
                        if seen {
                            out.push('\n');
                        }
                        seen = true;
                    }
                    collect_note_paragraph_text(c, out)?;
                }
            }
        }
        return Ok(());
    }
    match node.name.as_str() {
        "tab" | "ptab" | "cell" => out.push('\t'),
        "br" | "line-break" | "cr" => out.push('\n'),
        "noBreakHyphen" => out.push('\u{2011}'),
        _ => {
            if let Some(count) = node.space_count {
                let capped = count.min(MAX_OUTPUT);
                for _ in 0..capped {
                    out.push(' ');
                }
                if count > MAX_OUTPUT {
                    return Err(ExtractError::Truncation("Space repeat limit"));
                }
            } else {
                for child in &node.children {
                    match child {
                        XmlChild::Text(t) => out.push_str(t),
                        XmlChild::Node(c) => collect_note_paragraph_text(c, out)?,
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_note_paragraphs_as_strings(
    node: &XmlNode,
    out: &mut String,
) -> Result<(), ExtractError> {
    if is_hidden_tag(&node.name) || node.image_description.is_some() {
        return Ok(());
    }
    for child in &node.children {
        match child {
            XmlChild::Text(t) => out.push_str(t),
            XmlChild::Node(c) => match c.name.as_str() {
                "br" | "line-break" | "cr" => out.push('\n'),
                "hr" => {}
                "tbl" | "table" => {
                    // Footnote tables rarely appear inside txbxContent; emit cell strings.
                    let mut rows = Vec::new();
                    collect_all(c, &["tr", "table-row"], &["caption"], &mut rows);
                    for row in rows {
                        let mut cells = Vec::new();
                        collect_all(
                            row,
                            &["tc", "table-cell", "covered-table-cell", "td", "th"],
                            &[],
                            &mut cells,
                        );
                        while cells.last().is_some_and(|cell| !has_cell_text(cell)) {
                            cells.pop();
                        }
                        if cells.is_empty() {
                            continue;
                        }
                        for cell in cells {
                            if !is_covered(cell) {
                                collect_note_paragraphs_as_strings(cell, out)?;
                            }
                        }
                        out.push('\n');
                    }
                }
                "pre" if c.has_text => collect_note_paragraph_text(c, out)?,
                name if matches!(name, "p" | "h") || is_html_heading(name) => {
                    let level = heading_level(c);
                    if level > 0 {
                        for _ in 0..level.min(6) {
                            out.push('#');
                        }
                        out.push(' ');
                    }
                    collect_note_paragraph_text(c, out)?;
                    out.push('\n');
                }
                name if c.has_text
                    && (c.epub_block
                        || matches!(
                            name,
                            "blockquote"
                                | "figure"
                                | "figcaption"
                                | "aside"
                                | "address"
                                | "header"
                                | "footer"
                                | "article"
                        )) =>
                {
                    collect_note_paragraphs_as_strings(c, out)?;
                }
                name => {
                    if matches!(name, "ol" | "ul" | "dl") && !c.has_text {
                        continue;
                    }
                    let block = matches!(name, "li" | "div" | "section" | "dt" | "dd");
                    collect_note_paragraphs_as_strings(c, out)?;
                    if block {
                        out.push('\n');
                    }
                }
            },
        }
    }
    Ok(())
}

fn is_html_heading(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 2 && b[0] == b'h' && (b'1'..=b'6').contains(&b[1])
}

fn heading_level(node: &XmlNode) -> usize {
    if node.name == "h" {
        return node
            .attr("outline-level")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(1);
    }
    if is_html_heading(&node.name) {
        return (node.name.as_bytes()[1] - b'0') as usize;
    }
    let style = find_first(node, &["pStyle"], &["pPrChange", "txbxContent"]);
    if let Some(level) = node.word_outline_heading_level {
        return level;
    }
    if let Some(level) = style.and_then(|s| s.word_outline_heading_level) {
        return level;
    }
    style
        .and_then(|s| s.attr("val"))
        .and_then(|val| HEADING_STYLE.captures(val))
        .and_then(|caps| caps.get(1))
        .and_then(|m| m.as_str().parse::<usize>().ok())
        .unwrap_or(0)
}

fn emit_text(node: &XmlNode, sink: &mut Sink) -> Result<(), ExtractError> {
    if is_hidden_tag(&node.name) {
        return Ok(());
    }
    if let Some(desc) = &node.image_description {
        return sink.push(TextPart::ImageDescription(desc));
    }
    if node.name == "txbxContent" || node.odf_floating {
        return emit_paragraphs(node, sink);
    }
    if node.odf_inline_paragraphs {
        let mut seen = false;
        for child in &node.children {
            match child {
                XmlChild::Text(t) => sink.push(TextPart::Str(t))?,
                XmlChild::Node(c) => {
                    if matches!(c.name.as_str(), "p" | "h") {
                        if seen {
                            sink.push(TextPart::Str("\n"))?;
                        }
                        seen = true;
                    }
                    emit_text(c, sink)?;
                }
            }
        }
        return Ok(());
    }
    match node.name.as_str() {
        "tab" | "ptab" | "cell" => sink.push(TextPart::Str("\t")),
        "br" | "line-break" | "cr" => sink.push(TextPart::Str("\n")),
        "noBreakHyphen" => sink.push(TextPart::Str("\u{2011}")),
        _ => {
            if let Some(count) = node.space_count {
                let spaces = " ".repeat(count.min(MAX_OUTPUT));
                sink.push(TextPart::Str(&spaces))?;
                if count > MAX_OUTPUT {
                    return Err(ExtractError::Truncation("Space repeat limit"));
                }
                Ok(())
            } else {
                for child in &node.children {
                    match child {
                        XmlChild::Text(t) => sink.push(TextPart::Str(t))?,
                        XmlChild::Node(c) => emit_text(c, sink)?,
                    }
                }
                Ok(())
            }
        }
    }
}

fn emit_paragraphs(node: &XmlNode, sink: &mut Sink) -> Result<(), ExtractError> {
    if is_hidden_tag(&node.name) {
        return Ok(());
    }
    if node.image_description.is_some() {
        return emit_text(node, sink);
    }
    for child in &node.children {
        match child {
            XmlChild::Text(t) => sink.push(TextPart::Str(t))?,
            XmlChild::Node(c) => match c.name.as_str() {
                "br" | "line-break" | "cr" => sink.push(TextPart::Str("\n"))?,
                "hr" => sink.push(TextPart::ThematicBreak)?,
                "tbl" | "table" => emit_table(c, sink)?,
                "pre" if c.has_text => {
                    sink.push(TextPart::LineStart)?;
                    emit_text(c, sink)?;
                    sink.push(TextPart::LineStart)?;
                }
                name if matches!(name, "p" | "h") || is_html_heading(name) => {
                    sink.push(TextPart::ThematicBreak)?;
                    let level = heading_level(c);
                    if level > 0 {
                        let hashes = format!("{} ", "#".repeat(level.min(6)));
                        sink.push(TextPart::Str(&hashes))?;
                    }
                    emit_text(c, sink)?;
                    sink.push(TextPart::Str("\n"))?;
                }
                name if c.has_text
                    && (c.epub_block
                        || matches!(
                            name,
                            "blockquote"
                                | "figure"
                                | "figcaption"
                                | "aside"
                                | "address"
                                | "header"
                                | "footer"
                                | "article"
                        )) =>
                {
                    sink.push(TextPart::LineStart)?;
                    emit_paragraphs(c, sink)?;
                    sink.push(TextPart::LineStart)?;
                }
                name => {
                    if matches!(name, "ol" | "ul" | "dl") {
                        if !c.has_text {
                            continue;
                        }
                        sink.push(TextPart::LineStart)?;
                    }
                    let block = matches!(name, "li" | "div" | "section" | "dt" | "dd");
                    if block {
                        sink.push(TextPart::ThematicBreak)?;
                    }
                    emit_paragraphs(c, sink)?;
                    if block {
                        sink.push(TextPart::Str("\n"))?;
                    }
                }
            },
        }
    }
    Ok(())
}

fn emit_epub_table(node: &XmlNode, sink: &mut Sink) -> Result<(), ExtractError> {
    let mut occupied_until = vec![0u32; 512];
    let mut row_index: u32 = 0;
    let mut row_count: usize = 0;

    let mut ordered_parts: Vec<&XmlNode> = Vec::new();
    let mut footers: Vec<&XmlNode> = Vec::new();
    for part in node.child_nodes() {
        if part.name == "tfoot" {
            footers.push(part);
        } else {
            ordered_parts.push(part);
        }
    }
    ordered_parts.extend(footers);

    for part in ordered_parts {
        let row_group = matches!(part.name.as_str(), "thead" | "tbody" | "tfoot");
        if !row_group && part.name != "tr" {
            continue;
        }
        if row_group {
            occupied_until.fill(0);
        }
        let rows: Vec<&XmlNode> = if row_group {
            part.child_nodes().collect()
        } else {
            vec![part]
        };
        for row in rows {
            if row.name != "tr" {
                continue;
            }
            row_index = row_index.saturating_add(1);
            let cells: Vec<(&XmlNode, usize)> = row
                .child_nodes()
                .filter(|c| matches!(c.name.as_str(), "td" | "th"))
                .map(|cell| (cell, epub_span(cell.attr("rowspan"))))
                .collect();
            let last_text = cells.iter().rposition(|(cell, _)| has_cell_text(cell));
            if last_text.is_some() {
                row_count += 1;
                if row_count > 10_000 {
                    return Err(ExtractError::Truncation("Row limit"));
                }
                if row_count == 1 {
                    sink.push(TextPart::LineStart)?;
                }
            }
            let last_span = cells.iter().rposition(|(_, row_span)| *row_span != 1);
            let last_cell = match (last_text, last_span) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            let mut column = 0usize;
            let mut last_column = 0usize;
            if let Some(last_cell) = last_cell {
                for (index, &(cell, row_span)) in cells[..=last_cell].iter().enumerate() {
                    while column < occupied_until.len() && occupied_until[column] > row_index {
                        column += 1;
                    }
                    let width = epub_span(cell.attr("colspan")).clamp(1, 1000);
                    let end_column = column + width;
                    let in_bounds = column < occupied_until.len();
                    if !in_bounds && has_cell_text(cell) {
                        return Err(ExtractError::Truncation("Column limit"));
                    }
                    if in_bounds && row_span != 1 {
                        let end_row = if row_span == 0 {
                            u32::MAX
                        } else {
                            row_index.saturating_add(row_span.min(65_534) as u32)
                        };
                        let tracked_end = end_column.min(occupied_until.len());
                        for slot in &mut occupied_until[column..tracked_end] {
                            *slot = (*slot).max(end_row);
                        }
                    }
                    if in_bounds && last_text.is_some_and(|lt| index <= lt) {
                        if column > last_column {
                            let tabs = "\t".repeat(column - last_column);
                            sink.push(TextPart::Str(&tabs))?;
                        }
                        sink.push(TextPart::CellStart)?;
                        emit_paragraphs(cell, sink)?;
                        let fallback = odf_value(cell);
                        sink.push(TextPart::Fallback(&fallback))?;
                        sink.push(TextPart::CellEnd)?;
                        last_column = column;
                    }
                    column = end_column;
                }
            }
            if last_text.is_some() {
                sink.push(TextPart::Str("\n"))?;
            }
        }
        if row_group {
            occupied_until.fill(0);
        }
    }
    Ok(())
}

fn emit_table(node: &XmlNode, sink: &mut Sink) -> Result<(), ExtractError> {
    for caption in node.child_nodes() {
        if caption.name != "caption" {
            continue;
        }
        sink.push(TextPart::LineStart)?;
        emit_paragraphs(caption, sink)?;
        sink.push(TextPart::LineStart)?;
    }
    if node.epub_table {
        return emit_epub_table(node, sink);
    }
    let mut row_count = 0usize;
    let mut rows = Vec::new();
    collect_all(node, &["tr", "table-row"], &["caption"], &mut rows);
    for row in rows {
        let mut cells = Vec::new();
        collect_all(
            row,
            &["tc", "table-cell", "covered-table-cell", "td", "th"],
            &[],
            &mut cells,
        );
        while cells.last().is_some_and(|c| !has_cell_text(c)) {
            cells.pop();
        }
        if cells.is_empty() {
            continue;
        }
        let repeat = repeat_count(row.attr("number-rows-repeated"))?;
        let skipped = if row.name == "tr" {
            word_skipped_columns(row)
        } else {
            0
        };
        for _ in 0..repeat {
            row_count += 1;
            if row_count > 10_000 {
                return Err(ExtractError::Truncation("Row limit"));
            }
            let mut column = skipped;
            let mut gap = skipped;
            for cell in &cells {
                let count = repeat_count(cell.attr("number-columns-repeated"))?;
                let span = if cell.name == "tc" {
                    word_column_span(cell.child_named("tcPr"))
                } else {
                    1
                };
                for _ in 0..count {
                    column += span;
                    if column > 512 {
                        return Err(ExtractError::Truncation("Column limit"));
                    }
                    if gap > 0 {
                        sink.push(TextPart::ColumnGap(gap))?;
                    }
                    gap = span;
                    if is_covered(cell) {
                        continue;
                    }
                    sink.push(TextPart::CellStart)?;
                    emit_paragraphs(cell, sink)?;
                    let fallback = odf_value(cell);
                    sink.push(TextPart::Fallback(&fallback))?;
                    sink.push(TextPart::CellEnd)?;
                }
            }
            sink.push(TextPart::Str("\n"))?;
        }
    }
    Ok(())
}

enum OutlineEntry {
    Level(usize),
    BasedOn(String),
    None,
}

fn word_style_outline_level(
    outlines: &mut HashMap<String, OutlineEntry>,
    id: &str,
) -> Option<usize> {
    let first = match outlines.get(id) {
        Some(OutlineEntry::Level(n)) => return Some(*n),
        Some(OutlineEntry::None) | None => return None,
        Some(OutlineEntry::BasedOn(next)) => next.clone(),
    };
    let mut visited = vec![id.to_owned()];
    let mut visited_set = std::collections::HashSet::new();
    visited_set.insert(id.to_owned());
    let mut current = first;
    let level = loop {
        if !visited_set.insert(current.clone()) {
            break None;
        }
        match outlines.get(&current) {
            Some(OutlineEntry::Level(n)) => break Some(*n),
            Some(OutlineEntry::BasedOn(next)) => {
                visited.push(current);
                current = next.clone();
            }
            _ => {
                visited.push(current);
                break None;
            }
        }
    };
    for style_id in visited {
        outlines.insert(
            style_id,
            match level {
                Some(n) => OutlineEntry::Level(n),
                None => OutlineEntry::None,
            },
        );
    }
    level
}

fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

struct ArchiveParts<'a> {
    files: HashMap<String, String>,
    folded: HashMap<String, String>,
    extension: &'a str,
    notes: Vec<String>,
    cancelled: &'a AtomicBool,
}

impl<'a> ArchiveParts<'a> {
    fn new(entries: Vec<(String, String)>, extension: &'a str, cancelled: &'a AtomicBool) -> Self {
        let mut files = HashMap::with_capacity(entries.len());
        let mut folded = HashMap::with_capacity(entries.len());
        for (name, content) in entries {
            let key = fold_ascii(&name);
            folded.entry(key).or_insert_with(|| name.clone());
            files.insert(name, content);
        }
        Self {
            files,
            folded,
            extension,
            notes: Vec::new(),
            cancelled,
        }
    }

    fn part_name<'b>(&'b self, name: &'b str) -> &'b str {
        if self.files.contains_key(name) {
            name
        } else {
            self.folded
                .get(&fold_ascii(name))
                .map(String::as_str)
                .unwrap_or(name)
        }
    }

    fn has(&self, name: &str) -> bool {
        self.files.contains_key(self.part_name(name))
    }

    fn skip(&mut self, name: &str) {
        self.notes.push(format!(
            "\n[Skipped document part: {name} (missing or invalid XML).]\n"
        ));
    }

    fn read(
        &mut self,
        name: &str,
        word_styles: Option<WordStylesMode<'_>>,
        odf_text_styles: Option<&mut OdfTextStyles>,
    ) -> Result<XmlNode, ExtractError> {
        let Some(data) = self.files.get(self.part_name(name)) else {
            self.skip(name);
            return Ok(XmlNode::root());
        };
        match parse_xml(
            data,
            self.extension,
            word_styles,
            odf_text_styles,
            self.cancelled,
        ) {
            Ok(node) => Ok(node),
            Err(err @ (ExtractError::Truncation(_) | ExtractError::TimedOut)) => Err(err),
            Err(ExtractError::Message(_)) => {
                self.skip(name);
                Ok(XmlNode::root())
            }
        }
    }

    fn relations(
        &mut self,
        name: &str,
    ) -> Result<HashMap<String, Vec<(String, String)>>, ExtractError> {
        let root = self.read(name, None, None)?;
        let mut rels = Vec::new();
        collect_all(&root, &["Relationship"], &[], &mut rels);
        let mut map = HashMap::new();
        for rel in rels {
            if rel.attr("TargetMode") == Some("External") {
                continue;
            }
            if let Some(id) = rel.attr("Id") {
                map.insert(id.to_owned(), rel.attrs.clone());
            }
        }
        Ok(map)
    }

    fn main_part(&mut self, fallback: &str) -> Result<String, ExtractError> {
        if self.has("_rels/.rels") {
            let root = self.read("_rels/.rels", None, None)?;
            let mut rels = Vec::new();
            collect_all(&root, &["Relationship"], &[], &mut rels);
            let target = rels.into_iter().find_map(|rel| {
                (rel.attr("Type")
                    .is_some_and(|t| t.ends_with("/officeDocument"))
                    && rel.attr("TargetMode") != Some("External"))
                .then(|| rel.attr("Target").map(str::to_owned))
                .flatten()
            });
            if let Some(target) = target {
                let normalized = posix_normalize(&target);
                let main = normalized.strip_prefix('/').unwrap_or(&normalized);
                if !main.is_empty() && self.has(main) {
                    return Ok(main.to_owned());
                }
            }
        }
        Ok(fallback.to_owned())
    }
}

fn rel_attr<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub fn extract_archive_document(
    path: &Path,
    extension: &str,
    sink: &mut Sink,
    cancelled: &AtomicBool,
) -> Result<(), ExtractError> {
    let entries = read_archive(path, cancelled)?;
    let mut parts = ArchiveParts::new(entries, extension, cancelled);

    match extension {
        ".docx" => extract_docx(&mut parts, sink)?,
        ".odt" | ".ods" | ".odp" => extract_odf(&mut parts, extension, sink)?,
        ".xlsx" => extract_xlsx(&mut parts, sink)?,
        ".pptx" => extract_pptx(&mut parts, sink)?,
        ".epub" => {
            if !extract_epub(&mut parts, sink)? {
                return Ok(());
            }
        }
        _ => return Err(ExtractError::Message("Unsupported document".into())),
    }

    for note in &parts.notes {
        sink.push(TextPart::Str(note))?;
    }
    Ok(())
}

fn extract_docx(parts: &mut ArchiveParts<'_>, sink: &mut Sink) -> Result<(), ExtractError> {
    let main = parts.main_part("word/document.xml")?;
    let rels_path = part_rels(&main);
    let main_rels_node = if parts.has(&rels_path) {
        Some(parts.read(&rels_path, None, None)?)
    } else {
        None
    };
    let mut main_relations = Vec::new();
    if let Some(ref node) = main_rels_node {
        collect_all(node, &["Relationship"], &[], &mut main_relations);
    }
    let relation_target = |kind: &str| -> Option<String> {
        let suffix = format!("/{kind}");
        main_relations.iter().find_map(|rel| {
            (rel.attr("Type").is_some_and(|t| t.ends_with(&suffix))
                && rel.attr("TargetMode") != Some("External"))
            .then(|| rel.attr("Target").map(str::to_owned))
            .flatten()
        })
    };
    let dir = format!("/{}", posix_dirname(&main));
    let styles_target = relation_target("styles").filter(|s| !s.is_empty());
    let styles_path = posix_resolve(&dir, styles_target.as_deref().unwrap_or("styles.xml"))
        .trim_start_matches('/')
        .to_owned();
    let styles = if parts.has(&styles_path) {
        Some(parts.read(&styles_path, Some(WordStylesMode::Definitions), None)?)
    } else {
        None
    };
    let mut style_run_hidden: Option<WordStyleVisibility> =
        styles.as_ref().and_then(word_style_visibility);
    let mut doc = parts.read(
        &main,
        style_run_hidden.as_mut().map(WordStylesMode::Runtime),
        None,
    )?;

    for kind in ["footnote", "endnote"] {
        let plural = format!("{kind}s");
        let Some(note_target) = relation_target(&plural).filter(|s| !s.is_empty()) else {
            continue;
        };
        let note_path = posix_resolve(&dir, &note_target)
            .trim_start_matches('/')
            .to_owned();
        if note_path.is_empty() || !parts.has(&note_path) {
            continue;
        }
        let note_doc = parts.read(
            &note_path,
            style_run_hidden.as_mut().map(WordStylesMode::Runtime),
            None,
        )?;
        let mut notes = Vec::new();
        collect_all(&note_doc, &[kind], &[], &mut notes);
        let mut bodies: HashMap<String, String> = HashMap::new();
        for note in notes {
            let mut paras = Vec::new();
            word_note_paragraphs(note, &mut paras);
            let mut para_texts = Vec::with_capacity(paras.len());
            for para in paras {
                let mut text = String::new();
                collect_note_paragraph_text(para, &mut text)?;
                para_texts.push(text);
            }
            let body = para_texts.join("\n").trim().to_owned();
            if let Some(id) = note.attr("id")
                && !body.is_empty()
            {
                bodies.insert(id.to_owned(), body);
            }
        }
        let ref_name = format!("{kind}Reference");
        visit_all_mut(&mut doc, &ref_name, &[], &mut |reference| {
            let id = reference.attr("id").unwrap_or("");
            if let Some(body) = bodies.get(id) {
                reference.children = vec![XmlChild::Text(format!("[Note: {body}]"))];
            }
        });
    }

    if let Some(ref styles_doc) = styles {
        let mut outlines: HashMap<String, OutlineEntry> = HashMap::new();
        let mut headings: HashMap<String, String> = HashMap::new();
        let mut style_nodes = Vec::new();
        collect_all(styles_doc, &["style"], &[], &mut style_nodes);
        for style in style_nodes {
            let Some(id) = style.attr("styleId").filter(|s| !s.is_empty()) else {
                continue;
            };
            if style.attr("type").unwrap_or("paragraph") != "paragraph" {
                continue;
            }
            if let Some(level) = style.word_outline_heading_level {
                outlines.insert(id.to_owned(), OutlineEntry::Level(level));
            } else if let Some(based_on) = style.child_named("basedOn").and_then(|c| c.attr("val"))
            {
                outlines.insert(id.to_owned(), OutlineEntry::BasedOn(based_on.to_owned()));
            }
            if let Some(name) = style.child_named("name").and_then(|c| c.attr("val"))
                && let Some(caps) = HEADING_NAME.captures(name)
                && let Some(level) = caps.get(1)
            {
                let normalized = format!("Heading{}", level.as_str());
                if id != normalized {
                    headings.insert(id.to_owned(), normalized);
                }
            }
        }
        if !outlines.is_empty() || !headings.is_empty() {
            visit_all_mut(&mut doc, "pStyle", &["pPrChange"], &mut |p_style| {
                let id = p_style.attr("val").unwrap_or("").to_owned();
                if let Some(outline) = word_style_outline_level(&mut outlines, &id) {
                    p_style.word_outline_heading_level = Some(outline);
                } else if let Some(heading) = headings.get(&id) {
                    p_style.set_attr("val".to_owned(), heading.clone());
                }
            });
        }
    }

    emit_paragraphs(&doc, sink)
}

fn extract_odf(
    parts: &mut ArchiveParts<'_>,
    extension: &str,
    sink: &mut Sink,
) -> Result<(), ExtractError> {
    let mut odf_text_styles = if extension == ".odt" {
        Some(OdfTextStyles::default())
    } else {
        None
    };
    if let Some(ref mut styles) = odf_text_styles {
        let named = parts.files.get(parts.part_name("styles.xml")).cloned();
        if let Some(named_styles) = named
            && parse_xml(
                &named_styles,
                extension,
                None,
                Some(styles),
                parts.cancelled,
            )
            .is_err()
        {
            styles.text = OdfStyleFamily::default();
            styles.paragraph = OdfStyleFamily::default();
        }
    }
    let content = parts.read("content.xml", None, odf_text_styles.as_mut())?;
    if extension == ".odt" {
        let body = content
            .child_nodes()
            .next()
            .and_then(|first| first.child_named("body"))
            .unwrap_or(&content);
        emit_paragraphs(body, sink)?;
    } else {
        let mut targets = Vec::new();
        let target_name = if extension == ".ods" { "table" } else { "page" };
        collect_all(&content, &[target_name], &[], &mut targets);
        let mut index = 0usize;
        for part in targets {
            let heading = if extension == ".ods" {
                format!(
                    "\n\n## Sheet: {}\n",
                    part.attr("name").unwrap_or("Untitled")
                )
            } else {
                index += 1;
                format!("\n\n## Slide {index}\n")
            };
            sink.push(TextPart::Str(&heading))?;
            if extension == ".ods" {
                emit_table(part, sink)?;
                continue;
            }
            let notes_idx = part
                .children
                .iter()
                .position(|c| matches!(c, XmlChild::Node(n) if n.name == "notes"));
            let mut without_notes = part.clone();
            if let Some(idx) = notes_idx {
                without_notes.children.remove(idx);
            }
            emit_paragraphs(&without_notes, sink)?;
            if let Some(idx) = notes_idx
                && let XmlChild::Node(notes) = &part.children[idx]
                && has_cell_text(notes)
            {
                sink.push(TextPart::Str("\nNotes:\n"))?;
                emit_paragraphs(notes, sink)?;
            }
        }
    }
    Ok(())
}

fn extract_xlsx(parts: &mut ArchiveParts<'_>, sink: &mut Sink) -> Result<(), ExtractError> {
    let workbook_path = parts.main_part("xl/workbook.xml")?;
    let workbook_dir = posix_dirname(&workbook_path).to_owned();
    let resolve_workbook_part = |target: &str| -> String {
        posix_resolve(&format!("/{workbook_dir}"), target)
            .trim_start_matches('/')
            .to_owned()
    };
    let workbook = parts.read(&workbook_path, None, None)?;
    let rels = parts.relations(&part_rels(&workbook_path))?;
    let workbook_part_path = |part_kind: &str| -> String {
        let suffix = format!("/{part_kind}");
        let target = rels.values().find_map(|attrs| {
            rel_attr(attrs, "Type")
                .is_some_and(|t| t.ends_with(&suffix))
                .then(|| rel_attr(attrs, "Target"))
                .flatten()
        });
        let fallback = format!("{part_kind}.xml");
        resolve_workbook_part(target.filter(|t| !t.is_empty()).unwrap_or(&fallback))
    };
    let date_system = if find_first(&workbook, &["workbookPr"], &[])
        .and_then(|pr| pr.attr("date1904"))
        .is_some_and(|v| DATE_1904.is_match(v))
    {
        "1904"
    } else {
        "1900"
    };
    let styles_path = workbook_part_path("styles");
    let styles = if parts.has(&styles_path) {
        Some(parts.read(&styles_path, None, None)?)
    } else {
        None
    };
    let mut custom_formats: HashMap<String, String> = HashMap::new();
    let mut formats: Vec<Option<String>> = Vec::new();
    if let Some(ref styles_doc) = styles {
        let mut num_fmts = Vec::new();
        collect_all(styles_doc, &["numFmt"], &["dxfs", "dxf"], &mut num_fmts);
        for node in num_fmts {
            if let (Some(id), Some(code)) = (
                normalize_number_format_id(node.attr("numFmtId")),
                node.attr("formatCode"),
            ) {
                custom_formats.insert(id, code.to_owned());
            }
        }
        if let Some(cell_xfs) = find_first(styles_doc, &["cellXfs"], &[]) {
            for xf in cell_xfs.child_nodes() {
                formats.push(normalize_number_format_id(xf.attr("numFmtId")));
            }
        }
    }
    let shared_path = workbook_part_path("sharedStrings");
    let shared_doc = if parts.has(&shared_path) {
        Some(parts.read(&shared_path, None, None)?)
    } else {
        None
    };
    let mut strings: Vec<&XmlNode> = Vec::new();
    if let Some(ref shared) = shared_doc {
        collect_all(shared, &["si"], &[], &mut strings);
    }
    let populated_strings: Vec<bool> = strings.iter().map(|s| has_xstring_text(s)).collect();

    let mut sheets = Vec::new();
    collect_all(&workbook, &["sheet"], &[], &mut sheets);
    for sheet in sheets {
        let sheet_name = sheet
            .attr("name")
            .map(decode_xstring)
            .unwrap_or_else(|| "undefined".to_owned());
        sink.push(TextPart::Str(&format!("\n## Sheet: {sheet_name}\n")))?;
        let rel_id = sheet.attr("r:id").or_else(|| sheet.attr("id"));
        let target = rel_id
            .and_then(|id| rels.get(id))
            .and_then(|attrs| rel_attr(attrs, "Target"))
            .filter(|t| !t.is_empty());
        let Some(target) = target else {
            parts.skip(&format!("sheet relationship {sheet_name}"));
            continue;
        };
        let sheet_path = resolve_workbook_part(target);
        let sheet_doc = parts.read(&sheet_path, None, None)?;
        let mut rows = Vec::new();
        collect_all(&sheet_doc, &["row"], &[], &mut rows);
        let mut row_count = 0usize;
        for row in rows {
            check_cancelled(parts.cancelled)?;
            let mut cells: Vec<Option<&XmlNode>> = Vec::new();
            let mut next_column = 0usize;
            let mut columns_truncated = false;
            for cell in row.child_nodes().filter(|n| n.name == "c") {
                let column = cell
                    .attr("r")
                    .and_then(|r| CELL_COL_LETTERS.find(r))
                    .map(|m| {
                        m.as_str()
                            .bytes()
                            .fold(0usize, |n, b| {
                                n.saturating_mul(26).saturating_add((b - 64) as usize)
                            })
                            .saturating_sub(1)
                    })
                    .unwrap_or(next_column);
                next_column = column.saturating_add(1);

                let is_populated = {
                    let value = find_first(cell, &["v"], &[]);
                    match cell.attr("t") {
                        Some("s") => {
                            let raw = value
                                .and_then(|v| {
                                    v.children.iter().find_map(|c| match c {
                                        XmlChild::Text(t) => Some(t.trim()),
                                        XmlChild::Node(_) => None,
                                    })
                                })
                                .unwrap_or("");
                            !raw.is_empty()
                                && raw
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| populated_strings.get(i))
                                    .copied()
                                    .unwrap_or(false)
                        }
                        Some("inlineStr") => has_xstring_text(cell),
                        _ => {
                            if value.is_some_and(has_xstring_text) {
                                true
                            } else {
                                let mut formulas = Vec::new();
                                collect_all(cell, &["f"], &[], &mut formulas);
                                formulas.into_iter().any(has_cell_text)
                            }
                        }
                    }
                };
                if !is_populated {
                    continue;
                }
                if column >= 512 {
                    columns_truncated = true;
                    continue;
                }
                if cells.len() <= column {
                    cells.resize(column + 1, None);
                }
                cells[column] = Some(cell);
            }
            if cells.is_empty() && !columns_truncated {
                continue;
            }
            row_count += 1;
            if row_count > 10_000 {
                return Err(ExtractError::Truncation("Row limit"));
            }
            for (column, cell) in cells.iter().enumerate() {
                if column > 0 {
                    sink.push(TextPart::Str("\t"))?;
                }
                let Some(cell) = cell else {
                    continue;
                };
                let value = find_first(cell, &["v"], &[]);
                let raw = value
                    .and_then(|v| {
                        v.children.iter().find_map(|c| match c {
                            XmlChild::Text(t) => Some(t.as_str()),
                            XmlChild::Node(_) => None,
                        })
                    })
                    .unwrap_or("");
                match cell.attr("t") {
                    Some("s") => {
                        if let Ok(idx) = raw.trim().parse::<usize>()
                            && let Some(&shared) = strings.get(idx)
                        {
                            let mut chunks = Vec::new();
                            xstring_chunks(shared, &mut chunks);
                            sink.push(TextPart::CellStart)?;
                            for c in &chunks {
                                sink.push(TextPart::Str(c))?;
                            }
                            sink.push(TextPart::CellEnd)?;
                        }
                    }
                    Some("inlineStr") => {
                        let mut chunks = Vec::new();
                        xstring_chunks(cell, &mut chunks);
                        sink.push(TextPart::CellStart)?;
                        for c in &chunks {
                            sink.push(TextPart::Str(c))?;
                        }
                        sink.push(TextPart::CellEnd)?;
                    }
                    Some("b") if matches!(raw.trim(), "0" | "1") => {
                        sink.push(TextPart::CellStart)?;
                        sink.push(TextPart::Str(if raw.trim() == "1" {
                            "true"
                        } else {
                            "false"
                        }))?;
                        sink.push(TextPart::CellEnd)?;
                    }
                    other => {
                        if let Some(v) = value
                            && has_xstring_text(v)
                        {
                            let mut chunks = Vec::new();
                            xstring_chunks(v, &mut chunks);
                            sink.push(TextPart::CellStart)?;
                            for c in &chunks {
                                sink.push(TextPart::Str(c))?;
                            }
                            sink.push(TextPart::CellEnd)?;
                        } else {
                            let mut formulas = Vec::new();
                            collect_all(cell, &["f"], &[], &mut formulas);
                            for formula in formulas {
                                sink.push(TextPart::CellStart)?;
                                emit_text(formula, sink)?;
                                sink.push(TextPart::CellEnd)?;
                            }
                        }
                        let style_idx = cell
                            .attr("s")
                            .map(|s| s.trim().parse::<usize>().ok())
                            .unwrap_or(Some(0));
                        let format_id = style_idx
                            .and_then(|idx| formats.get(idx))
                            .and_then(|f| f.as_deref());
                        let format = format_id.and_then(|id| custom_formats.get(id));
                        if matches!(other, None | Some("n"))
                            && !raw.trim().is_empty()
                            && let Some(fid) = format_id
                            && !fid.is_empty()
                            && fid != "0"
                            && !format.is_some_and(|f| f.eq_ignore_ascii_case("general"))
                        {
                            let note = match format {
                                Some(f) if !f.is_empty() => format!(
                                    " [Excel numFmtId={fid}; format={f}; date system {date_system}]"
                                ),
                                _ => format!(" [Excel numFmtId={fid}; date system {date_system}]"),
                            };
                            sink.push(TextPart::Str(&note))?;
                        }
                    }
                }
            }
            sink.push(TextPart::Str("\n"))?;
            if columns_truncated {
                return Err(ExtractError::Truncation("Column limit"));
            }
        }
    }
    Ok(())
}

fn extract_pptx(parts: &mut ArchiveParts<'_>, sink: &mut Sink) -> Result<(), ExtractError> {
    let presentation_path = parts.main_part("ppt/presentation.xml")?;
    let presentation_dir = posix_dirname(&presentation_path).to_owned();
    let rels = parts.relations(&part_rels(&presentation_path))?;
    let pres_root = parts.read(&presentation_path, None, None)?;
    let presentation = pres_root.child_nodes().next();
    let slide_list = presentation.and_then(|p| p.child_named("sldIdLst"));
    let mut inherited = HashMap::new();
    if let Some(p) = presentation {
        for (k, v) in &p.attrs {
            inherited.insert(k.clone(), v.clone());
        }
    }
    if let Some(sl) = slide_list {
        for (k, v) in &sl.attrs {
            inherited.insert(k.clone(), v.clone());
        }
    }
    let slides: Vec<&XmlNode> = slide_list
        .map(|sl| sl.child_nodes().filter(|n| n.name == "sldId").collect())
        .unwrap_or_default();
    let mut index = 0usize;
    for slide in slides {
        index += 1;
        sink.push(TextPart::Str(&format!("\n\n## Slide {index}\n")))?;
        let target = slide_relationship_id(slide, &inherited)
            .and_then(|id| rels.get(id))
            .and_then(|attrs| rel_attr(attrs, "Target"))
            .filter(|t| !t.is_empty());
        let Some(target) = target else {
            parts.skip(&format!("slide relationship {index}"));
            continue;
        };
        let name = posix_resolve(&format!("/{presentation_dir}"), target)
            .trim_start_matches('/')
            .to_owned();
        let slide_doc = parts.read(&name, None, None)?;
        emit_paragraphs(&slide_doc, sink)?;
        let slide_rels_path = part_rels(&name);
        if !parts.has(&slide_rels_path) {
            continue;
        }
        let slide_rels_doc = parts.read(&slide_rels_path, None, None)?;
        let mut slide_rels = Vec::new();
        collect_all(&slide_rels_doc, &["Relationship"], &[], &mut slide_rels);
        for rel in slide_rels {
            let Some(rel_target) = rel.attr("Target").filter(|t| !t.is_empty()) else {
                continue;
            };
            if !rel.attr("Type").is_some_and(|t| t.ends_with("/notesSlide"))
                || rel.attr("TargetMode") == Some("External")
            {
                continue;
            }
            let notes_path = if let Some(stripped) = rel_target.strip_prefix('/') {
                stripped.to_owned()
            } else {
                posix_join(&[posix_dirname(&name), rel_target])
            };
            let notes_raw = parts.read(&notes_path, None, None)?;
            let notes_page = without_notes_page_placeholders(&notes_raw);
            if !has_cell_text(&notes_page) {
                continue;
            }
            sink.push(TextPart::Str("Notes:\n"))?;
            emit_paragraphs(&notes_page, sink)?;
        }
    }
    Ok(())
}

/// Returns `false` if it already emitted `parts.notes` and returned early.
fn extract_epub(parts: &mut ArchiveParts<'_>, sink: &mut Sink) -> Result<bool, ExtractError> {
    let container = parts.read("META-INF/container.xml", None, None)?;
    let mut rootfile = find_first(&container, &["rootfile"], &[])
        .and_then(|rf| rf.attr("full-path"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let Some(mut rootfile_path) = rootfile.take() else {
        if parts.notes.is_empty() {
            parts.skip("EPUB package");
        }
        for note in &parts.notes {
            sink.push(TextPart::Str(note))?;
        }
        return Ok(false);
    };
    if let Some(decoded) = decode_uri_component(&rootfile_path) {
        if parts.files.contains_key(&decoded) {
            rootfile_path = decoded;
        } else if !parts.has(&rootfile_path) {
            let normalized = posix_normalize(&decoded);
            if parts.files.contains_key(&normalized) {
                rootfile_path = normalized;
            }
        }
    }
    let package_xml = parts.read(&rootfile_path, None, None)?;
    let mut item_nodes = Vec::new();
    collect_all(&package_xml, &["item"], &[], &mut item_nodes);
    let mut items: HashMap<String, String> = HashMap::new();
    for item in item_nodes {
        if let (Some(id), Some(href)) = (item.attr("id"), item.attr("href")) {
            items.insert(id.to_owned(), href.to_owned());
        }
    }
    let mut itemrefs = Vec::new();
    collect_all(&package_xml, &["itemref"], &[], &mut itemrefs);
    let mut index = 0usize;
    for itemref in itemrefs {
        index += 1;
        sink.push(TextPart::Str(&format!("\n\n## Chapter {index}\n")))?;
        let href = itemref
            .attr("idref")
            .and_then(|id| items.get(id))
            .filter(|h| !h.is_empty());
        let Some(href) = href else {
            parts.skip(&format!("chapter {index}"));
            continue;
        };
        let path_only = href.split(['?', '#']).next().unwrap_or("");
        let Some(decoded) = decode_uri_component(path_only) else {
            parts.skip(&format!("chapter {index}"));
            continue;
        };
        let name = posix_normalize(&posix_join(&[posix_dirname(&rootfile_path), &decoded]));
        let chapter = parts.read(&name, None, None)?;
        emit_paragraphs(&chapter, sink)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_spans_past_the_column_limit_leave_the_next_row_readable() {
        let root = parse_xml(r#"<table><tr><td colspan="999">A</td><td rowspan="2"/></tr><tr><td>B</td></tr></table>"#, ".epub", None, None, &AtomicBool::new(false)).unwrap();
        let mut sink = Sink::new(".epub");
        emit_epub_table(root.child_nodes().next().unwrap(), &mut sink).unwrap();
        assert_eq!(sink.finish(false).unwrap(), "A\nB");
    }

    #[test]
    fn named_letters_in_an_epub_read_as_the_letters_html_names() {
        // quick-xml 0.41 read `&alpha;` as `;`, so a book's formulas lost their letters.
        let root = parse_xml(
            "<p>&alpha; &Aopf; &scaron;</p>",
            ".epub",
            None,
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut sink = Sink::new(".epub");
        emit_paragraphs(&root, &mut sink).unwrap();
        assert_eq!(sink.finish(false).unwrap(), "α 𝔸 š");
    }
}

#[cfg(test)]
#[test]
fn fixed_patterns_compile() {
    LazyLock::force(&XSTRING_ESCAPE);
    LazyLock::force(&NUM_FMT_INT);
    LazyLock::force(&HEADING_STYLE);
    LazyLock::force(&HEADING_NAME);
    LazyLock::force(&EPUB_SPAN);
    LazyLock::force(&DATE_1904);
    LazyLock::force(&CELL_COL_LETTERS);
}
