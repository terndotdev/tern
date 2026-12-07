//! A snapshot's bounded UTF-8 tail, keeping cuts out of terminal control sequences.
//!
//! Ported from `packages/contracts/src/terminal.ts` at `UPSTREAM_REF`.

const GROUND: u32 = 0;
const ESCAPE: u32 = 1;
const ESCAPE_INTERMEDIATE: u32 = 2;
const CSI: u32 = 3;
const DCS: u32 = 4;
const SOS_PM_APC: u32 = 5;
const OSC: u32 = 6;

fn next(state: u32, unit: u16, c1: &mut Option<(u8, usize)>) -> u32 {
    let unit = u32::from(unit);
    if unit == 0x1b {
        return ESCAPE;
    }
    if state == GROUND || unit == 0x18 || unit == 0x1a {
        return GROUND;
    }
    let mut mode = state & 7;
    if unit < 0x80 {
        return match mode {
            ESCAPE if unit < 0x20 || unit == 0x7f => mode,
            ESCAPE if unit < 0x30 => ESCAPE_INTERMEDIATE,
            ESCAPE => match unit {
                0x5b => CSI,
                0x5d => OSC,
                0x50 => DCS,
                0x58 | 0x5e | 0x5f => SOS_PM_APC,
                _ => GROUND,
            },
            ESCAPE_INTERMEDIATE if 0x30 <= unit && unit != 0x7f => GROUND,
            CSI if 0x40 <= unit && unit != 0x7f => GROUND,
            OSC if unit == 7 => GROUND,
            _ => mode,
        };
    }
    if mode == OSC {
        return mode;
    }
    if (0xd800..=0xdbff).contains(&unit) {
        return mode | (unit << 3);
    }
    let mut codepoint = unit;
    if (0xdc00..=0xdfff).contains(&unit) {
        if state < 8 {
            return mode;
        }
        codepoint = 0x10000 + (((state >> 3) - 0xd800) << 10) + (unit - 0xdc00);
    }
    let mut shift = if codepoint > 0xffff {
        12
    } else if codepoint > 0x7ff {
        6
    } else {
        0
    };
    loop {
        let byte = (0x80 | ((codepoint >> shift) & 0x3f)) as u8;
        if byte < 0xa0 {
            match byte {
                0x9d => return OSC,
                0x90 => mode = DCS,
                0x9b => mode = CSI,
                0x98 | 0x9e..=0x9f => mode = SOS_PM_APC,
                _ => {
                    *c1 = Some((byte, shift / 6));
                    return GROUND;
                }
            }
        }
        if shift == 0 {
            break;
        }
        shift -= 6;
    }
    mode
}

pub(super) fn state_after(mut state: u32, text: &str) -> u32 {
    if let Some(offset) = text.rfind('\x1b') {
        state = ESCAPE;
        for unit in text[offset + 1..].encode_utf16() {
            if state == GROUND {
                break;
            }
            state = next(state, unit, &mut None);
        }
    } else {
        for unit in text.encode_utf16() {
            if state == GROUND {
                break;
            }
            state = next(state, unit, &mut None);
        }
    }
    state
}

pub(super) fn sequence_end(mut state: u32, text: &str) -> usize {
    for (offset, ch) in text.char_indices() {
        if state == GROUND {
            return offset;
        }
        let mut units = [0; 2];
        for unit in ch.encode_utf16(&mut units) {
            state = next(state, *unit, &mut None);
        }
    }
    text.len()
}

/// A wire snapshot's history and optional parser state for a prefix too long to include.
#[derive(Debug, PartialEq, Eq)]
pub struct SnapshotHistory {
    pub history: String,
    pub sequence_state: Option<u32>,
}

pub fn retain_snapshot(history: &str, max_bytes: usize) -> SnapshotHistory {
    let retained = retained_history(history, max_bytes);
    if !retained.is_empty() {
        return SnapshotHistory {
            history: retained,
            sequence_state: None,
        };
    }
    if let Some(start) = history.rfind('\x1b') {
        let pending = &history[start..];
        let state = state_after(GROUND, pending);
        if state != GROUND {
            return if pending.len() <= max_bytes {
                SnapshotHistory {
                    history: pending.to_owned(),
                    sequence_state: None,
                }
            } else {
                SnapshotHistory {
                    history: retained,
                    sequence_state: Some(state),
                }
            };
        }
    }
    SnapshotHistory {
        history: retained,
        sequence_state: None,
    }
}

fn retained_history(history: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if history.len() <= max_bytes {
        return history.to_owned();
    }
    let mut start = history.len() - max_bytes;
    while !history.is_char_boundary(start) {
        start += 1;
    }
    let mut state = state_after(GROUND, &history[..start]);
    let retained = &history[start..];
    let mut end = 0;
    let mut c1 = None;
    for (offset, ch) in retained.char_indices() {
        if state == GROUND {
            break;
        }
        let mut units = [0; 2];
        for unit in ch.encode_utf16(&mut units) {
            state = next(state, *unit, &mut c1);
        }
        end = offset + ch.len_utf8();
    }
    let tail = &retained[end..];
    let (control, replacement_count) = match c1 {
        Some((byte @ (0x84 | 0x85 | 0x88 | 0x8d), count)) => {
            (format!("\x1b{}", char::from(byte - 0x40)), count)
        }
        Some((_, count)) => (String::new(), count),
        None => (String::new(), 0),
    };
    let available = max_bytes.saturating_sub(tail.len() + control.len());
    format!(
        "{control}{}{tail}",
        "\u{fffd}".repeat(replacement_count.min(available / 3))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_codepoint_boundaries_and_drops_partial_control_sequences() {
        assert_eq!(retained_history("ab한글", 4), "글");
        assert_eq!(retained_history("abc\x1b[31mred", 7), "red");
        assert_eq!(retained_history("abc\x1b]0;title\x07text", 9), "text");
    }
    #[test]
    fn preserves_unfinished_prefix_or_reports_its_state() {
        assert_eq!(
            retain_snapshot("hello\x1b[31", 4),
            SnapshotHistory {
                history: "\x1b[31".into(),
                sequence_state: None
            }
        );
        assert_eq!(
            retain_snapshot("hello\x1b[31", 2),
            SnapshotHistory {
                history: String::new(),
                sequence_state: Some(CSI)
            }
        );
    }
}
