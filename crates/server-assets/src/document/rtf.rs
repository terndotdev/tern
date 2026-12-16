//! RTF text extractor, ported from `upstream/apps/server/src/provider/documentTextWorker.ts`.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use encoding_rs::Encoding;

use super::xml::{ExtractError, check_cancelled};
use super::{MAX_OUTPUT, Sink, TextPart};

const MAX_RTF_DEPTH: usize = 128;

fn font_code_page(value: i64) -> Option<&'static Encoding> {
    let label = match value {
        0 => "windows-1252",
        77 => "macintosh",
        128 => "shift_jis",
        129 => "euc-kr",
        134 => "gbk",
        136 => "big5",
        161 => "windows-1253",
        162 => "windows-1254",
        163 => "windows-1258",
        177 => "windows-1255",
        178 => "windows-1256",
        186 => "windows-1257",
        204 => "windows-1251",
        222 => "windows-874",
        238 => "windows-1250",
        255 => "ibm866",
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

fn rtf_code_page(value: i64) -> Option<&'static Encoding> {
    let label = match value {
        0 => "windows-1252",
        866 => "ibm866",
        874 => "windows-874",
        932 => "shift_jis",
        936 => "gbk",
        949 => "euc-kr",
        950 => "big5",
        10000 => "macintosh",
        54936 => "gb18030",
        65001 => "utf-8",
        1250 => "windows-1250",
        1251 => "windows-1251",
        1252 => "windows-1252",
        1253 => "windows-1253",
        1254 => "windows-1254",
        1255 => "windows-1255",
        1256 => "windows-1256",
        1257 => "windows-1257",
        1258 => "windows-1258",
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

fn symbol_text(control: &str) -> Option<&'static str> {
    match control {
        "endash" => Some("\u{2013}"),
        "emdash" => Some("\u{2014}"),
        "enspace" => Some("\u{2002}"),
        "emspace" => Some("\u{2003}"),
        "qmspace" => Some("\u{2005}"),
        "lquote" => Some("\u{2018}"),
        "rquote" => Some("\u{2019}"),
        "ldblquote" => Some("\u{201C}"),
        "rdblquote" => Some("\u{201D}"),
        "bullet" => Some("\u{2022}"),
        "zwj" => Some("\u{200D}"),
        "zwnj" => Some("\u{200C}"),
        "ltrmark" => Some("\u{200E}"),
        "rtlmark" => Some("\u{200F}"),
        "~" => Some("\u{00A0}"),
        "_" => Some("\u{2011}"),
        "-" => Some(""),
        _ => None,
    }
}

fn is_skip_destination(control: &str) -> bool {
    matches!(
        control,
        "fonttbl"
            | "colortbl"
            | "stylesheet"
            | "info"
            | "pict"
            | "object"
            | "fldinst"
            | "sp"
            | "shprslt"
            | "header"
            | "headerf"
            | "headerl"
            | "headerr"
            | "footer"
            | "footerf"
            | "footerl"
            | "footerr"
    )
}

fn parse_signed_digits(bytes: &[u8]) -> Option<(i64, usize)> {
    let mut i = 0;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let s = std::str::from_utf8(&bytes[..i]).ok()?;
    let val = s.parse::<i64>().ok()?;
    Some((val, i))
}

fn rtf_group_end(source: &[u8], start: usize, outer_depth: usize) -> Option<usize> {
    let mut depth = outer_depth + 1;
    let mut i = start;
    while depth <= MAX_RTF_DEPTH && i < source.len() {
        match source[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == outer_depth {
                    return Some(i);
                }
            }
            b'\\' => {
                i += 1;
                if i >= source.len() {
                    break;
                }
                if matches!(source[i], b'\\' | b'{' | b'}') {
                    i += 1;
                } else if source[i..].len() >= 3
                    && source[i..i + 3].eq_ignore_ascii_case(b"bin")
                    && !source.get(i + 3).is_some_and(u8::is_ascii_alphabetic)
                {
                    let is_lower_bin = &source[i..i + 3] == b"bin";
                    i += 3;
                    let param = parse_signed_digits(&source[i..]);
                    if let Some((_, len)) = param {
                        i += len;
                    }
                    if source.get(i) == Some(&b' ') {
                        i += 1;
                    }
                    if is_lower_bin {
                        let (size, _) = param?;
                        if size < 0 {
                            return None;
                        }
                        i = i.saturating_add(size as usize);
                    }
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn skip_crlf(source: &[u8], mut i: usize) -> usize {
    while i < source.len() && matches!(source[i], b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn match_ud_destination(source: &[u8], start: usize) -> Option<usize> {
    let mut i = skip_crlf(source, start);
    if source.get(i) != Some(&b'{') {
        return None;
    }
    i = skip_crlf(source, i + 1);
    if source.get(i) != Some(&b'\\') || source.get(i + 1) != Some(&b'*') {
        return None;
    }
    i = skip_crlf(source, i + 2);
    if source.get(i..i + 3) != Some(b"\\ud") {
        return None;
    }
    i += 3;
    if let Some(&next) = source.get(i) {
        if next.is_ascii_alphabetic()
            || next.is_ascii_digit()
            || (next == b'-' && source.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
        if next == b' ' {
            i += 1;
        }
    }
    Some(i)
}

fn match_footnote_start(source: &[u8], start: usize) -> Option<usize> {
    let mut i = skip_crlf(source, start);
    if source.get(i) == Some(&b'\\') && source.get(i + 1) == Some(&b'*') {
        i = skip_crlf(source, i + 2);
    }
    if source.get(i..i + 9) != Some(b"\\footnote") {
        return None;
    }
    i += 9;
    if let Some(&next) = source.get(i) {
        if next.is_ascii_alphabetic()
            || next.is_ascii_digit()
            || (next == b'-' && source.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            return None;
        }
        if next == b' ' {
            i += 1;
        }
    }
    Some(i)
}

fn rtf_unicode_destination(
    source: &[u8],
    start: usize,
    outer_depth: usize,
    verified_through: usize,
) -> Option<(usize, usize)> {
    let i = skip_crlf(source, start);
    if source.get(i) != Some(&b'{') {
        return None;
    }
    let ansi_end = rtf_group_end(source, i + 1, outer_depth)?;
    let body = match_ud_destination(source, ansi_end)?;
    let end = if body < verified_through {
        verified_through
    } else {
        rtf_group_end(source, body, outer_depth)?
    };
    Some((body, end))
}

#[derive(Clone, Copy)]
struct RtfState {
    skip: bool,
    deleted: bool,
    hidden_text: bool,
    in_table: bool,
    uc: usize,
    font: Option<i64>,
    font_table: bool,
    font_file: bool,
    decoder: &'static Encoding,
}

impl RtfState {
    fn hidden(&self) -> bool {
        self.skip || self.deleted || self.hidden_text
    }
}

struct RtfEmitter<'a> {
    sink: &'a mut Sink,
    last: Option<char>,
    after_nested_cell: bool,
    pending_high_surrogate: Option<u16>,
}

impl<'a> RtfEmitter<'a> {
    fn new(sink: &'a mut Sink) -> Self {
        Self {
            sink,
            last: None,
            after_nested_cell: false,
            pending_high_surrogate: None,
        }
    }

    fn flush_surrogate(&mut self) -> Result<(), ExtractError> {
        if self.pending_high_surrogate.take().is_some() {
            self.emit_str_inner("\u{FFFD}")?;
        }
        Ok(())
    }

    fn emit_u16(&mut self, unit: u16) -> Result<(), ExtractError> {
        if (0xD800..=0xDBFF).contains(&unit) {
            self.flush_surrogate()?;
            self.pending_high_surrogate = Some(unit);
            return Ok(());
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(hi) = self.pending_high_surrogate.take() {
                let cp = 0x10000 + (((hi as u32) - 0xD800) << 10) + ((unit as u32) - 0xDC00);
                let mut buf = [0u8; 4];
                let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                return self.emit_str_inner(ch.encode_utf8(&mut buf));
            }
            return self.emit_str_inner("\u{FFFD}");
        }
        self.flush_surrogate()?;
        let mut buf = [0u8; 4];
        let ch = char::from_u32(unit as u32).unwrap_or('\u{FFFD}');
        self.emit_str_inner(ch.encode_utf8(&mut buf))
    }

    fn emit_str(&mut self, part: &str) -> Result<(), ExtractError> {
        self.flush_surrogate()?;
        self.emit_str_inner(part)
    }

    fn emit_str_inner(&mut self, part: &str) -> Result<(), ExtractError> {
        let mut first_non_nul: Option<char> = None;
        let mut last_non_nul: Option<char> = None;
        for ch in part.chars() {
            if ch != '\0' {
                if first_non_nul.is_none() {
                    first_non_nul = Some(ch);
                }
                last_non_nul = Some(ch);
            }
        }
        if let Some(first) = first_non_nul {
            if self.after_nested_cell
                && self.last.is_some_and(|c| !c.is_whitespace())
                && !first.is_whitespace()
            {
                self.sink.push(TextPart::Str(" "))?;
            }
            self.after_nested_cell = false;
            self.last = last_non_nul;
        }
        self.sink.push(TextPart::Str(part))
    }

    fn emit_nested_cell_end(&mut self) -> Result<(), ExtractError> {
        self.flush_surrogate()?;
        self.after_nested_cell = true;
        Ok(())
    }

    fn emit_part(&mut self, part: TextPart<'_>) -> Result<(), ExtractError> {
        self.flush_surrogate()?;
        self.sink.push(part)
    }
}

fn is_shpinst_after_star(rest: &[u8]) -> bool {
    if rest.first() != Some(&b'*') {
        return false;
    }
    let i = skip_crlf(rest, 1);
    rest.get(i..i + 8)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"\\shpinst"))
        && !rest.get(i + 8).is_some_and(u8::is_ascii_alphabetic)
}

pub fn extract_rtf(
    source: &[u8],
    sink: &mut Sink,
    cancelled: &AtomicBool,
) -> Result<(), ExtractError> {
    if !source.starts_with(b"{\\rtf") {
        return Err(ExtractError::Message("Invalid RTF document".into()));
    }
    let mut state = RtfState {
        skip: false,
        deleted: false,
        hidden_text: false,
        in_table: false,
        uc: 1,
        font: Some(0),
        font_table: false,
        font_file: false,
        decoder: encoding_rs::WINDOWS_1252,
    };
    let mut stack: Vec<RtfState> = Vec::new();
    let mut fonts: HashMap<i64, &'static Encoding> = HashMap::new();
    let mut default_font: Option<i64> = Some(0);
    let mut encoded: Vec<u8> = Vec::new();
    let max_encoded = source.len().min(MAX_OUTPUT * 4 + 4);
    let mut fallback: usize = 0;
    let mut verified_through: usize = 0;
    let mut footnote_depth: Option<usize> = None;
    let mut emitter = RtfEmitter::new(sink);

    let flush_bytes = |encoded: &mut Vec<u8>,
                       state: &RtfState,
                       fonts: &HashMap<i64, &'static Encoding>,
                       emitter: &mut RtfEmitter<'_>|
     -> Result<(), ExtractError> {
        if encoded.is_empty() {
            return Ok(());
        }
        let dec = state
            .font
            .and_then(|f| fonts.get(&f).copied())
            .unwrap_or(state.decoder);
        let decoded = dec.decode(encoded).0.into_owned();
        encoded.clear();
        emitter.emit_str(&decoded)
    };

    let emit_byte = |byte: u8,
                     encoded: &mut Vec<u8>,
                     state: &RtfState,
                     fonts: &HashMap<i64, &'static Encoding>,
                     emitter: &mut RtfEmitter<'_>|
     -> Result<(), ExtractError> {
        if (encoded.is_empty() && byte < 128) || (!encoded.is_empty() && byte < 0x30) {
            flush_bytes(encoded, state, fonts, emitter)?;
            let mut buf = [0u8; 4];
            let s = char::from(byte).encode_utf8(&mut buf);
            return emitter.emit_str(s);
        }
        if encoded.len() == max_encoded {
            flush_bytes(encoded, state, fonts, emitter)?;
        }
        encoded.push(byte);
        Ok(())
    };

    let mut i: usize = 0;
    let mut steps: usize = 0;
    while i < source.len() {
        steps += 1;
        if steps.is_multiple_of(4096) {
            check_cancelled(cancelled)?;
        }
        let b = source[i];
        if b == b'{' || b == b'}' {
            flush_bytes(&mut encoded, &state, &fonts, &mut emitter)?;
            fallback = 0;
        }
        if b == b'{' {
            stack.push(state);
            if stack.len() > MAX_RTF_DEPTH {
                return Err(ExtractError::Truncation("RTF depth limit"));
            }
            if let Some(after_footnote) = match_footnote_start(source, i + 1) {
                i = after_footnote;
                if state.hidden() || footnote_depth.is_some() {
                    state.skip = true;
                } else {
                    footnote_depth = Some(stack.len());
                    emitter.emit_part(TextPart::RtfNoteStart)?;
                }
                continue;
            }
            i += 1;
        } else if b == b'}' {
            if footnote_depth == Some(stack.len()) {
                footnote_depth = None;
                emitter.emit_part(TextPart::RtfNoteEnd)?;
            }
            if let Some(prev) = stack.pop() {
                state = prev;
            }
            i += 1;
        } else if b == b'\\' {
            let rest_end = (i + 80).min(source.len());
            let rest = &source[i + 1..rest_end];
            if rest.len() >= 3
                && rest[0] == b'\''
                && rest[1].is_ascii_hexdigit()
                && rest[2].is_ascii_hexdigit()
            {
                let byte = std::str::from_utf8(&rest[1..3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .ok_or_else(|| ExtractError::Message("Invalid RTF hex escape".into()))?;
                if fallback > 0 {
                    fallback -= 1;
                } else if !state.hidden() {
                    emit_byte(byte, &mut encoded, &state, &fonts, &mut emitter)?;
                }
                i += 4;
                continue;
            }
            let alpha_len = rest.iter().take_while(|c| c.is_ascii_alphabetic()).count();
            if alpha_len > 0 {
                let control = std::str::from_utf8(&rest[..alpha_len])
                    .map_err(|_| ExtractError::Message("Invalid RTF control word".into()))?;
                let mut consumed = alpha_len;
                let param = parse_signed_digits(&rest[consumed..]);
                let value = param.map(|(v, len)| {
                    consumed += len;
                    v
                });
                if rest.get(consumed) == Some(&b' ') {
                    consumed += 1;
                }
                i += 1 + consumed;
                if control == "bin" {
                    let Some(v) = value.filter(|&v| v >= 0) else {
                        return Err(ExtractError::Message("Invalid RTF binary length".into()));
                    };
                    i = i.saturating_add(v as usize);
                }
                if fallback > 0 {
                    fallback -= 1;
                    continue;
                }
                flush_bytes(&mut encoded, &state, &fonts, &mut emitter)?;
                if control == "upr" {
                    if let Some((body, end)) =
                        rtf_unicode_destination(source, i, stack.len(), verified_through)
                    {
                        stack.push(state);
                        if stack.len() > MAX_RTF_DEPTH {
                            return Err(ExtractError::Truncation("RTF depth limit"));
                        }
                        verified_through = end;
                        i = body;
                    }
                    continue;
                }
                if is_skip_destination(control) {
                    state.skip = true;
                }
                match control {
                    "fonttbl" => state.font_table = true,
                    "fontfile" => state.font_file = true,
                    "deff" => {
                        state.font = value;
                        default_font = value;
                    }
                    "f" => {
                        state.font = value;
                        if state.font_table
                            && let Some(v) = value
                        {
                            fonts.remove(&v);
                        }
                    }
                    "fcharset" if state.font_table => {
                        if let Some(v) = value {
                            if v == 1 {
                                if let Some(f) = state.font {
                                    fonts.remove(&f);
                                }
                            } else if let Some(enc) = font_code_page(v)
                                && let Some(f) = state.font
                            {
                                fonts.insert(f, enc);
                            }
                        }
                    }
                    "cpg" if state.font_table && !state.font_file => {
                        if let Some(v) = value
                            && let Some(enc) = rtf_code_page(v)
                            && let Some(f) = state.font
                        {
                            fonts.insert(f, enc);
                        }
                    }
                    _ => {}
                }
                if control == "intbl" {
                    state.in_table = true;
                } else if control == "pard" {
                    state.in_table = false;
                }
                if control == "deleted" {
                    state.deleted = value != Some(0);
                } else if control == "v" {
                    state.hidden_text = value != Some(0);
                } else if control == "plain" {
                    state.deleted = false;
                    state.hidden_text = false;
                    state.font = default_font;
                }
                if control == "mac" {
                    state.decoder = encoding_rs::MACINTOSH;
                } else if control == "ansicpg" {
                    let Some(enc) = value.and_then(rtf_code_page) else {
                        return Err(ExtractError::Message("Unsupported RTF code page".into()));
                    };
                    state.decoder = enc;
                } else if control == "uc" {
                    let Some(v) = value.filter(|&v| v >= 0) else {
                        return Err(ExtractError::Message("Invalid RTF fallback count".into()));
                    };
                    state.uc = v as usize;
                } else if control == "u" {
                    if !state.hidden()
                        && let Some(v) = value
                    {
                        let adjusted = if v < 0 { v + 65536 } else { v };
                        let unit = (adjusted & 0xFFFF) as u16;
                        emitter.emit_u16(unit)?;
                    }
                    fallback = state.uc;
                } else if !state.hidden()
                    && matches!(control, "par" | "line" | "sect" | "page" | "column")
                {
                    let sep = if state.in_table && matches!(control, "par" | "line") {
                        " "
                    } else {
                        "\n"
                    };
                    emitter.emit_str(sep)?;
                } else if !state.hidden() && control == "tab" {
                    emitter.emit_str("\t")?;
                } else if !state.skip && control == "row" {
                    emitter.emit_str("\n")?;
                } else if !state.skip && control == "cell" {
                    emitter.emit_str("\t")?;
                } else if !state.skip && control == "nestcell" {
                    emitter.emit_nested_cell_end()?;
                } else if !state.hidden()
                    && let Some(sym) = symbol_text(control)
                {
                    emitter.emit_str(sym)?;
                }
            } else {
                i += 2;
                if fallback > 0 {
                    fallback -= 1;
                } else if let Some(&ch) = rest.first() {
                    if !state.hidden() && matches!(ch, b'\\' | b'{' | b'}') {
                        emit_byte(ch, &mut encoded, &state, &fonts, &mut emitter)?;
                    } else {
                        flush_bytes(&mut encoded, &state, &fonts, &mut emitter)?;
                        if ch == b'*' && !is_shpinst_after_star(rest) {
                            state.skip = true;
                        } else if !state.hidden() && matches!(ch, b'\n' | b'\r') {
                            emitter.emit_str(if state.in_table { " " } else { "\n" })?;
                        } else if !state.hidden()
                            && let Ok(s) = std::str::from_utf8(&[ch])
                            && let Some(sym) = symbol_text(s)
                        {
                            emitter.emit_str(sym)?;
                        }
                    }
                }
            }
        } else if b != b'\n' && b != b'\r' {
            if fallback > 0 {
                fallback -= 1;
            } else if !state.hidden() {
                emit_byte(b, &mut encoded, &state, &fonts, &mut emitter)?;
            }
            i += 1;
        } else {
            i += 1;
        }
    }
    flush_bytes(&mut encoded, &state, &fonts, &mut emitter)?;
    emitter.flush_surrogate()?;
    Ok(())
}

#[cfg(test)]
#[test]
fn invalid_binary_length_does_not_affect_the_next_rtf() {
    let mut sink = Sink::new(".rtf");
    let cancelled = AtomicBool::new(false);
    assert!(extract_rtf(br"{\rtf1\bin-1", &mut sink, &cancelled).is_err());
    let mut sink = Sink::new(".rtf");
    extract_rtf(br"{\rtf1 A\'42}", &mut sink, &cancelled).unwrap();
    assert_eq!(sink.finish(false).unwrap(), "AB");
}
