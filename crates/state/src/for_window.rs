use tern_l10n::Locale;

/// What lasts until the window closes.
pub(super) struct ForWindow {
    /// The language the window shows, to see when the setting changes it.
    locale: Locale,
}

impl ForWindow {
    pub(super) fn new(locale: Locale) -> Self {
        Self { locale }
    }

    pub(super) fn speak(&mut self, locale: Locale) {
        self.locale = locale;
    }

    pub(super) fn locale(&self) -> Locale {
        self.locale
    }
}
