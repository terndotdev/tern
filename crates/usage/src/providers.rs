//! The providers the page names, in upstream's order and colors
//! (`usageProviders.ts`), and the provider picker that hides some.

use std::collections::BTreeSet;

use tern_protocol::usage::{PROVIDER_ANTIGRAVITY, PROVIDER_CLAUDE, PROVIDER_CODEX};

/// How a provider's line, dot and bar are colored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tint {
    /// An sRGB color, `0xRRGGBB`.
    Rgb(u32),
    /// The theme's text color, mixed into the background by the share
    /// given: 1.0 is the text color itself.
    Ink(f32),
}

/// A provider as the page names and colors it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Presentation {
    /// The name [`tern_protocol::usage::UsageBucket::provider`] gives.
    pub id: &'static str,
    pub label: &'static str,
    pub tint: Tint,
    /// The provider driver whose mark it shows.
    pub driver: &'static str,
}

/// Every provider upstream's page knows, in its order. An upstream server
/// can answer for the ones tern's own server does not read.
pub const KNOWN: [Presentation; 8] = [
    Presentation {
        id: PROVIDER_CODEX,
        label: "Codex",
        tint: Tint::Ink(1.0),
        driver: "codex",
    },
    Presentation {
        id: PROVIDER_CLAUDE,
        label: "Claude Code",
        tint: Tint::Rgb(0xd97757),
        driver: "claudeAgent",
    },
    Presentation {
        id: "grok",
        label: "Grok Build",
        tint: Tint::Ink(0.72),
        driver: "grok",
    },
    Presentation {
        id: "cursor",
        label: "Cursor",
        tint: Tint::Rgb(0x8b8b8b),
        driver: "cursor",
    },
    Presentation {
        id: "opencode",
        label: "OpenCode",
        tint: Tint::Rgb(0x5b9bbd),
        driver: "opencode",
    },
    Presentation {
        id: PROVIDER_ANTIGRAVITY,
        label: "Antigravity",
        tint: Tint::Rgb(0x8c7bd1),
        driver: "antigravity",
    },
    Presentation {
        id: "pi",
        label: "Pi",
        tint: Tint::Rgb(0x4d9f8a),
        driver: "pi",
    },
    Presentation {
        id: "muse",
        label: "Muse Code",
        tint: Tint::Rgb(0x0866ff),
        driver: "muse",
    },
];

/// The providers tern's own server reads, which the picker always lists.
pub const READ_BY_TERN: [&str; 3] = [PROVIDER_CODEX, PROVIDER_CLAUDE, PROVIDER_ANTIGRAVITY];

/// How the page shows `provider`: a known one as upstream does, another by
/// its own name in a neutral gray.
pub fn presentation(provider: &str) -> Presentation {
    KNOWN
        .iter()
        .find(|known| known.id == provider)
        .copied()
        .unwrap_or(Presentation {
            id: "",
            label: "",
            tint: Tint::Ink(0.44),
            driver: "",
        })
}

/// `provider`'s name on the page.
pub fn label(provider: &str) -> &str {
    match presentation(provider).label {
        "" => provider,
        known => known,
    }
}

/// Where `provider` goes in upstream's order; unknown ones go last, by name.
fn rank(provider: &str) -> (usize, &str) {
    let index = KNOWN.iter().position(|known| known.id == provider);
    (index.unwrap_or(KNOWN.len()), provider)
}

/// `providers` in upstream's order, each once.
pub fn ordered<'a>(providers: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut list: Vec<&str> = providers.into_iter().collect();
    list.sort_by(|a, b| rank(a).cmp(&rank(b)));
    list.dedup();
    list.into_iter().map(str::to_owned).collect()
}

/// What the provider picker's button says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerLabel {
    All,
    None,
    /// The one provider shown, by its name.
    One(String),
    /// How many are shown.
    Some(usize),
}

/// The providers the user hid, as upstream's `hiddenProviders`: a provider
/// is shown until hidden, so one that first appears in a later answer shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Picker {
    hidden: BTreeSet<String>,
}

impl Picker {
    pub fn shows(&self, provider: &str) -> bool {
        !self.hidden.contains(provider)
    }

    pub fn hidden(&self) -> &BTreeSet<String> {
        &self.hidden
    }

    /// Shows `provider` or hides it.
    pub fn toggle(&mut self, provider: &str) {
        if !self.hidden.remove(provider) {
            self.hidden.insert(provider.to_owned());
        }
    }

    /// Shows every provider, or hides every one of `listed`.
    pub fn set_all(&mut self, show: bool, listed: &[String]) {
        self.hidden.clear();
        if !show {
            self.hidden.extend(listed.iter().cloned());
        }
    }

    /// Whether every one of `listed` shows, as the "All" item's check.
    pub fn all_shown(&self, listed: &[String]) -> bool {
        listed.iter().all(|provider| self.shows(provider))
    }

    /// The button's words for the providers `listed`.
    pub fn label(&self, listed: &[String]) -> PickerLabel {
        let shown: Vec<&String> = listed.iter().filter(|p| self.shows(p)).collect();
        match shown.as_slice() {
            _ if shown.len() == listed.len() => PickerLabel::All,
            [] => PickerLabel::None,
            [one] => PickerLabel::One(label(one).to_owned()),
            _ => PickerLabel::Some(shown.len()),
        }
    }
}

/// The providers the picker lists: those tern's server reads, and any other
/// an answer named, in upstream's order.
pub fn listed<'a>(answered: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    ordered(READ_BY_TERN.into_iter().chain(answered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_lists_terns_providers_and_any_other_answered_in_upstreams_order() {
        assert_eq!(listed([]), ["codex", "claude", "antigravity"]);
        assert_eq!(
            listed(["zeta", "cursor", "claude"]),
            ["codex", "claude", "cursor", "antigravity", "zeta"]
        );
        assert_eq!(label("zeta"), "zeta");
        assert_eq!(label("claude"), "Claude Code");
    }

    #[test]
    fn the_picker_label_follows_what_is_hidden() {
        let listed = listed([]);
        let mut picker = Picker::default();
        assert_eq!(picker.label(&listed), PickerLabel::All);
        assert!(picker.all_shown(&listed));

        picker.toggle("codex");
        assert!(!picker.shows("codex"));
        assert_eq!(picker.label(&listed), PickerLabel::Some(2));
        assert!(!picker.all_shown(&listed));

        picker.toggle("antigravity");
        assert_eq!(
            picker.label(&listed),
            PickerLabel::One("Claude Code".into())
        );

        picker.toggle("claude");
        assert_eq!(picker.label(&listed), PickerLabel::None);

        picker.set_all(true, &listed);
        assert_eq!(picker.label(&listed), PickerLabel::All);
        picker.set_all(false, &listed);
        assert_eq!(picker.label(&listed), PickerLabel::None);

        // Showing one again takes it out of the hidden set.
        picker.toggle("codex");
        assert_eq!(picker.label(&listed), PickerLabel::One("Codex".into()));
    }

    #[test]
    fn a_provider_first_seen_later_shows() {
        let mut picker = Picker::default();
        picker.set_all(false, &listed([]));
        let later = listed(["cursor"]);
        assert!(picker.shows("cursor"));
        assert_eq!(picker.label(&later), PickerLabel::One("Cursor".into()));
    }
}
