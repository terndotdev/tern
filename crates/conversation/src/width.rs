//! How wide the conversation and the composer grow.

/// How wide the conversation and the composer grow on a wide window, as
/// upstream's chat width setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChatWidth {
    /// A column about as wide as is easy to read.
    #[default]
    Comfortable,
    Wide,
    /// The whole width of the main area.
    Full,
}

impl ChatWidth {
    pub const ALL: [ChatWidth; 3] = [ChatWidth::Comfortable, ChatWidth::Wide, ChatWidth::Full];

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            ChatWidth::Comfortable => "comfortable",
            ChatWidth::Wide => "wide",
            ChatWidth::Full => "full",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|width| width.key() == key)
    }

    /// The widest the column grows, in pixels, where a rem is `rem` pixels;
    /// `None` for no limit. Upstream measures it in rems (46rem and 72rem),
    /// so a larger text size widens it and a line holds as many words.
    pub fn max_width(self, rem: f32) -> Option<f32> {
        let rems = match self {
            ChatWidth::Comfortable => 46.,
            ChatWidth::Wide => 72.,
            ChatWidth::Full => return None,
        };
        Some(rems * rem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_width_follows_the_text_size() {
        assert_eq!(ChatWidth::Comfortable.max_width(16.), Some(736.));
        assert_eq!(ChatWidth::Wide.max_width(16.), Some(1152.));
        assert_eq!(ChatWidth::Full.max_width(16.), None);
        assert_eq!(ChatWidth::Comfortable.max_width(20.), Some(920.));
        assert_eq!(ChatWidth::Full.max_width(20.), None);
    }
}
