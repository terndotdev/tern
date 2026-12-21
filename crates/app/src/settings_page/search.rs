//! Which settings a search in the settings page finds.

/// A section of the settings, with the texts it and each of its items are
/// found by: titles, descriptions and keywords.
pub struct Searchable<'a, S, I> {
    pub section: S,
    pub texts: Vec<&'a str>,
    pub items: Vec<(I, Vec<&'a str>)>,
}

/// Whether every word of `query` is in one of `texts`, ignoring case. A
/// query with no words finds everything.
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let texts: Vec<String> = texts.iter().map(|text| text.to_lowercase()).collect();
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .all(|word| texts.iter().any(|text| text.contains(&word)))
}

/// The sections `query` finds, in order, each with the items to show: all
/// of a section found by its own title or description, else those found by
/// theirs. A section with nothing found is left out.
pub fn find<S: Copy, I: Copy>(query: &str, sections: &[Searchable<S, I>]) -> Vec<(S, Vec<I>)> {
    sections
        .iter()
        .filter_map(|section| {
            let whole = matches(query, &section.texts);
            let items: Vec<I> = section
                .items
                .iter()
                .filter(|(_, texts)| whole || matches(query, texts))
                .map(|(item, _)| *item)
                .collect();
            (whole || !items.is_empty()).then_some((section.section, items))
        })
        .collect()
}

/// The section to show: the one chosen while the search finds it, else the
/// first it finds, or none when it finds nothing.
pub fn shown<S: Copy + PartialEq, I>(chosen: S, found: &[(S, Vec<I>)]) -> Option<S> {
    found
        .iter()
        .find(|(section, _)| *section == chosen)
        .or_else(|| found.first())
        .map(|(section, _)| *section)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections() -> Vec<Searchable<'static, &'static str, &'static str>> {
        vec![
            Searchable {
                section: "appearance",
                texts: vec!["Appearance", "Theme, language and text size"],
                items: vec![
                    ("theme", vec!["Theme", "Light or dark", "mode color"]),
                    ("text size", vec!["Text size", "The size of text", "font"]),
                ],
            },
            Searchable {
                section: "files",
                texts: vec!["Files", "Where files open"],
                items: vec![("open files", vec!["Open files", "Finder, browser"])],
            },
            Searchable {
                section: "notifications",
                texts: vec!["알림", "스레드가 끝나면 알려 줘요"],
                items: vec![("notifications", vec!["알림", "배너"])],
            },
        ]
    }

    #[test]
    fn finds_a_section_without_individually_searchable_items() {
        let sections = [Searchable::<_, ()> {
            section: "performance",
            texts: vec!["Performance", "Live CPU and memory use"],
            items: vec![],
        }];
        assert_eq!(find("memory", &sections), vec![("performance", vec![])]);
        assert!(find("files", &sections).is_empty());
    }

    #[test]
    fn an_empty_query_finds_everything() {
        assert!(matches("", &["anything"]));
        assert!(matches("   ", &[]));
        let found = find("", &sections());
        assert_eq!(
            found,
            vec![
                ("appearance", vec!["theme", "text size"]),
                ("files", vec!["open files"]),
                ("notifications", vec!["notifications"]),
            ]
        );
    }

    #[test]
    fn words_match_in_any_text_ignoring_case() {
        assert!(matches("DARK", &["Light or dark"]));
        assert!(matches("light mode", &["Light or dark", "mode color"]));
        assert!(!matches("light sepia", &["Light or dark", "mode color"]));
        assert!(matches("배너", &["알림", "배너"]));
    }

    #[test]
    fn a_section_found_by_its_title_shows_all_its_items() {
        assert_eq!(
            find("appearance", &sections()),
            vec![("appearance", vec!["theme", "text size"])]
        );
    }

    #[test]
    fn an_item_found_by_its_texts_shows_alone() {
        assert_eq!(
            find("font", &sections()),
            vec![("appearance", vec!["text size"])]
        );
        assert_eq!(
            find("finder", &sections()),
            vec![("files", vec!["open files"])]
        );
        assert_eq!(
            find("알림", &sections()),
            vec![("notifications", vec!["notifications"])]
        );
    }

    #[test]
    fn a_query_found_nowhere_finds_nothing() {
        assert!(find("bluetooth", &sections()).is_empty());
    }

    #[test]
    fn the_chosen_section_stays_while_found() {
        let found = find("", &sections());
        assert_eq!(shown("files", &found), Some("files"));
        let found = find("font", &sections());
        assert_eq!(shown("files", &found), Some("appearance"));
        let found = find("bluetooth", &sections());
        assert_eq!(shown("files", &found), None);
    }
}
