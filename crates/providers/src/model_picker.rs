//! What the composer's model picker lists: the tab it opens on, the models of
//! a tab or a search in their order, what Cmd-1 to Cmd-9 pick, the starred
//! models, and where each option of a model goes.
//!
//! Ported from `ModelPickerContent.tsx` and `ComposerModelEffort.tsx` in
//! `upstream/apps/web/src/components/chat`, `sortProviderModelItems` in
//! `upstream/apps/web/src/modelOrdering.ts`, `modelSearch.ts` in
//! `upstream/packages/client-runtime/src` and `searchRanking.ts` in
//! `upstream/packages/shared/src`.

use std::sync::Arc;

use tern_protocol::server::{
    ModelFavorite, OptionChoice, OptionDescriptor, OptionKind, ServerProvider,
};
use tern_protocol::shell::ModelSelection;

use crate::controls::Runtime;
use crate::models::ModelChoice;

/// How many models Cmd-1 to Cmd-9 reach.
pub const JUMP_COUNT: usize = 9;

/// What the model control and its picker show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelPickerState {
    /// The models the user can pick.
    pub models: Arc<[ModelChoice]>,
    /// All providers of the server, including ones that cannot run, so a thread on a
    /// disabled or missing model still displays its name and icon.
    pub providers: Arc<[ServerProvider]>,
    /// The starred models.
    pub favorites: Arc<[ModelFavorite]>,
    /// What is picked, if that is known.
    pub selection: Option<ModelSelection>,
    /// What the control says while nothing is, in place of the request to choose a model.
    pub unselected: Option<String>,
    /// The runtime mode, which can be picked here too where it goes with the model.
    pub runtime: Option<Runtime>,
}

impl ModelPickerState {
    /// The current selection and its index in `models`, if found.
    pub fn picked(&self) -> Option<(&ModelSelection, Option<usize>)> {
        let selection = self.selection.as_ref()?;
        let index = self.models.iter().position(|choice| choice.is(selection));
        Some((selection, index))
    }

    /// The current selection and its `ModelChoice`, if it is in `models`.
    pub fn picked_choice(&self) -> Option<(&ModelSelection, &ModelChoice)> {
        let (selection, index) = self.picked()?;
        Some((selection, self.models.get(index?)?))
    }
}

/// A tab of the picker's rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tab {
    /// The starred models of every provider.
    Favorites,
    /// One provider's models, by its instance id.
    Provider(String),
}

/// A row of the picker's list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// A model, by its index in the models the picker was given.
    Model(usize),
    /// The row that shows or hides the provider's older models.
    Legacy { expanded: bool },
}

/// Whether `choice` is starred.
pub fn is_favorite(favorites: &[ModelFavorite], choice: &ModelChoice) -> bool {
    favorites
        .iter()
        .any(|favorite| favorite.provider == choice.instance_id && favorite.model == choice.slug)
}

/// `favorites` with `model` of `provider` starred or not. A new star goes
/// last, as the server adds it.
///
/// Ported from the `setModelFavorites` change in
/// `upstream/packages/shared/src/serverSettings.ts`.
pub fn set_favorite(
    favorites: &[ModelFavorite],
    provider: &str,
    model: &str,
    favorite: bool,
) -> Vec<ModelFavorite> {
    let same = |entry: &ModelFavorite| entry.provider == provider && entry.model == model;
    let mut next: Vec<ModelFavorite> = favorites.to_vec();
    if favorite {
        if !next.iter().any(same) {
            next.push(ModelFavorite {
                provider: provider.to_owned(),
                model: model.to_owned(),
            });
        }
    } else {
        next.retain(|entry| !same(entry));
    }
    next
}

/// The providers on the rail, in the order their models come.
pub fn providers(models: &[ModelChoice]) -> Vec<&ModelChoice> {
    let mut seen: Vec<&ModelChoice> = Vec::new();
    for choice in models {
        if !seen
            .iter()
            .any(|first| first.instance_id == choice.instance_id)
        {
            seen.push(choice);
        }
    }
    seen
}

/// The tab the picker opens on: Favorites when a starred model can be
/// picked, else the provider of the current model, else the first provider.
pub fn opening_tab(
    models: &[ModelChoice],
    favorites: &[ModelFavorite],
    current_instance: Option<&str>,
) -> Tab {
    if models.iter().any(|choice| is_favorite(favorites, choice)) {
        return Tab::Favorites;
    }
    let instance = current_instance
        .filter(|instance| models.iter().any(|choice| choice.instance_id == *instance))
        .or_else(|| models.first().map(|choice| choice.instance_id.as_str()));
    instance.map_or(Tab::Favorites, |instance| {
        Tab::Provider(instance.to_owned())
    })
}

/// The tab before or after `tab` on the rail, Favorites first, around the
/// ends.
pub fn adjacent_tab(models: &[ModelChoice], tab: &Tab, forward: bool) -> Tab {
    let tabs: Vec<Tab> = std::iter::once(Tab::Favorites)
        .chain(
            providers(models)
                .into_iter()
                .map(|choice| Tab::Provider(choice.instance_id.clone())),
        )
        .collect();
    let count = tabs.len();
    let next = match tabs.iter().position(|candidate| candidate == tab) {
        Some(index) if forward => (index + 1) % count,
        Some(index) => (index + count - 1) % count,
        None if forward => 0,
        None => count - 1,
    };
    tabs[next].clone()
}

/// The rows the picker lists for `tab`, or for `query` across every
/// provider while one is typed.
///
/// - A search ranks every model by how well it matches, starred ones
///   ahead on a tie.
/// - Favorites lists the starred models in the providers' order.
/// - A provider lists its starred models first, then the rest. Its older
///   models that are not starred follow a Show More row, and show above it
///   once it is opened.
pub fn rows(
    models: &[ModelChoice],
    tab: &Tab,
    favorites: &[ModelFavorite],
    query: &str,
    legacy_expanded: bool,
) -> Vec<Row> {
    if !normalize(query).is_empty() {
        let mut ranked: Vec<(i64, bool, usize)> = models
            .iter()
            .enumerate()
            .filter_map(|(index, choice)| {
                let favorite = is_favorite(favorites, choice);
                score_model(choice, favorite, query).map(|score| (score, favorite, index))
            })
            .collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        return ranked
            .into_iter()
            .map(|(_, _, index)| Row::Model(index))
            .collect();
    }
    let instance = match tab {
        Tab::Favorites => {
            return models
                .iter()
                .enumerate()
                .filter(|(_, choice)| is_favorite(favorites, choice))
                .map(|(index, _)| Row::Model(index))
                .collect();
        }
        Tab::Provider(instance) => instance,
    };
    let mut listed: Vec<(usize, bool)> = models
        .iter()
        .enumerate()
        .filter(|(_, choice)| &choice.instance_id == instance)
        .map(|(index, choice)| (index, is_favorite(favorites, choice)))
        .collect();
    // A stable sort keeps each group in the provider's order.
    listed.sort_by_key(|(_, favorite)| !favorite);
    let (legacy, current): (Vec<_>, Vec<_>) = listed
        .into_iter()
        .partition(|(index, favorite)| models[*index].is_legacy && !favorite);
    let mut rows: Vec<Row> = current
        .into_iter()
        .map(|(index, _)| Row::Model(index))
        .collect();
    if !legacy.is_empty() {
        if legacy_expanded {
            rows.extend(legacy.into_iter().map(|(index, _)| Row::Model(index)));
        }
        rows.push(Row::Legacy {
            expanded: legacy_expanded,
        });
    }
    rows
}

/// The models Cmd-1 to Cmd-9 pick: the first nine models listed.
pub fn jump_targets(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Model(index) => Some(*index),
            Row::Legacy { .. } => None,
        })
        .take(JUMP_COUNT)
        .collect()
}

/// The model Cmd-`n` picks, counting from 1.
pub fn jump_target(rows: &[Row], n: usize) -> Option<usize> {
    n.checked_sub(1)
        .and_then(|index| jump_targets(rows).get(index).copied())
}

// Search ranking. A lower score is a better match.

const FAVORITE_BOOST: i64 = 24;
const EXACT_NAME_SCORE: i64 = -1000;

fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

/// How well `query` matches `value`, both trimmed and lowercased: the
/// value whole, then its start, a word in it, anywhere in it, and last its
/// letters in order.
fn score_query_match(value: &str, query: &str, base: i64) -> Option<i64> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    if value == query {
        return Some(base);
    }
    if value.starts_with(query) {
        return Some(base + 2);
    }
    if [" ", "-", "_", "/"]
        .iter()
        .any(|marker| value.contains(&format!("{marker}{query}")))
    {
        return Some(base + 4);
    }
    if value.contains(query) {
        return Some(base + 6);
    }
    if query.chars().count() >= 3 {
        return score_subsequence(value, query).map(|score| base + 100 + score);
    }
    None
}

/// How closely the letters of `query` follow each other in `value`, or
/// `None` when they are not all there in order.
fn score_subsequence(value: &str, query: &str) -> Option<i64> {
    let query: Vec<char> = query.chars().collect();
    let mut next = 0;
    let mut first = None;
    let mut previous: Option<usize> = None;
    let mut gaps = 0;
    for (index, c) in value.chars().enumerate() {
        if c != query[next] {
            continue;
        }
        first.get_or_insert(index);
        if let Some(previous) = previous {
            gaps += (index - previous - 1) as i64;
        }
        previous = Some(index);
        next += 1;
        if next == query.len() {
            let span = (index - first.unwrap_or(index) + 1 - query.len()) as i64;
            return Some(gaps * 3 + span);
        }
    }
    None
}

/// How well `query` matches `choice`, or `None` when a word of it matches
/// nothing. Each word takes its best field; the name counts most and the
/// slug least. A starred model gains a little.
fn score_model(choice: &ModelChoice, favorite: bool, query: &str) -> Option<i64> {
    let words: Vec<String> = normalize(query)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return Some(0);
    }
    let collapse = |text: &str| {
        normalize(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let joined = words.join(" ");
    if joined == collapse(&choice.name) || joined == collapse(&choice.short_name) {
        return Some(EXACT_NAME_SCORE);
    }
    let driver = choice.driver.clone().unwrap_or_default();
    let mut fields = vec![normalize(&choice.name)];
    if choice.short_name != choice.name {
        fields.push(normalize(&choice.short_name));
    }
    fields.push(normalize(&driver));
    fields.push(normalize(&choice.provider));
    fields.push(normalize(
        &[
            choice.name.as_str(),
            choice.short_name.as_str(),
            driver.as_str(),
            choice.provider.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" "),
    ));
    fields.push(normalize(&choice.slug));
    let mut score = 0;
    for word in &words {
        score += fields
            .iter()
            .enumerate()
            .filter_map(|(index, field)| score_query_match(field, word, index as i64 * 10))
            .min()?;
    }
    Some(if favorite {
        score - FAVORITE_BOOST
    } else {
        score
    })
}

// Where a model's options go.

/// The ids of the options that set how hard a model reasons.
const REASONING_IDS: [&str; 8] = [
    "reasoningEffort",
    "effort",
    "reasoning",
    "variant",
    "reasoning_effort",
    "thinking_level",
    "thought_level",
    "thinking",
];

/// Whether `option` sets how hard the model reasons.
pub fn is_reasoning(option: &OptionDescriptor) -> bool {
    (matches!(option.kind, OptionKind::Select { .. })
        && option.role.as_deref() == Some("reasoning"))
        || is_reasoning_id(&option.id)
}

/// Whether `id` names a reasoning option even without a model catalog.
pub fn is_reasoning_id(id: &str) -> bool {
    REASONING_IDS.contains(&id)
}

/// Where a model's options go in the picker.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OptionLayout<'a> {
    /// Heads the option column with its levels.
    pub reasoning: Option<&'a OptionDescriptor>,
    /// Follow the levels in the column, one row each.
    pub others: Vec<&'a OptionDescriptor>,
    /// The bottom bar's Standard and Fast: a service tier, or a fast mode.
    pub speed: Option<&'a OptionDescriptor>,
    /// The bottom bar's Ultracode toggle.
    pub ultracode: Option<&'a OptionDescriptor>,
}

/// Places `options`: the service tier, Fast mode and Ultracode go in the
/// bottom bar, the reasoning control heads the column, and the rest follow
/// it, selects before flags.
pub fn layout(options: &[OptionDescriptor]) -> OptionLayout<'_> {
    let is_select = |option: &&OptionDescriptor| matches!(option.kind, OptionKind::Select { .. });
    let is_flag = |option: &&OptionDescriptor| option.kind == OptionKind::Boolean;
    let speed = options
        .iter()
        .filter(is_select)
        .find(|option| option.id == "serviceTier")
        .or_else(|| {
            options
                .iter()
                .filter(is_flag)
                .find(|option| option.id == "fastMode")
        });
    let ultracode = options
        .iter()
        .filter(is_flag)
        .find(|option| option.id == "ultracode");
    let in_bar = |option: &OptionDescriptor| {
        speed.is_some_and(|speed| std::ptr::eq(speed, option))
            || ultracode.is_some_and(|ultracode| std::ptr::eq(ultracode, option))
    };
    let column: Vec<&OptionDescriptor> = options
        .iter()
        .filter(is_select)
        .chain(options.iter().filter(is_flag))
        .filter(|option| !in_bar(option))
        .collect();
    let reasoning = column.iter().copied().find(|option| is_reasoning(option));
    let others = column
        .into_iter()
        .filter(|option| reasoning.is_none_or(|reasoning| !std::ptr::eq(reasoning, *option)))
        .collect();
    OptionLayout {
        reasoning,
        others,
        speed,
        ultracode,
    }
}

/// The choices of a select the picker offers, without those only the prompt
/// sets.
pub fn offered_choices(option: &OptionDescriptor) -> Vec<&OptionChoice> {
    match &option.kind {
        OptionKind::Select {
            options,
            prompt_injected_values,
        } => options
            .iter()
            .filter(|choice| !prompt_injected_values.contains(&choice.id))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(instance: &str, provider: &str, name: &str) -> ModelChoice {
        let driver = match provider {
            "Claude" => "claudeAgent",
            "Codex" => "codex",
            other => other,
        };
        ModelChoice {
            instance_id: instance.into(),
            provider: provider.into(),
            driver: Some(driver.into()),
            slug: name.to_lowercase().replace(' ', "-"),
            name: name.into(),
            short_name: crate::models::short_name(name, None, Some(driver)),
            is_legacy: false,
            runtime_modes: None,
            plan_mode: false,
            options: Vec::new(),
        }
    }

    fn catalog() -> Vec<ModelChoice> {
        let mut models: Vec<ModelChoice> = [
            "Claude Opus 5.5",
            "Claude Sonnet 5.5",
            "Claude Opus 4.8",
            "Claude Opus 4.7",
            "Claude Haiku 5.5",
        ]
        .into_iter()
        .map(|name| model("claude", "Claude", name))
        .chain(
            ["GPT-6.1 Sol", "GPT-6 Luna", "GPT-5.5"]
                .into_iter()
                .map(|name| model("codex", "Codex", name)),
        )
        .collect();
        models[3].is_legacy = true;
        models
    }

    fn star(instance: &str, slug: &str) -> ModelFavorite {
        ModelFavorite {
            provider: instance.into(),
            model: slug.into(),
        }
    }

    fn names(models: &[ModelChoice], rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Model(index) => models[*index].name.clone(),
                Row::Legacy { expanded: false } => "Show more".into(),
                Row::Legacy { expanded: true } => "Show less".into(),
            })
            .collect()
    }

    fn search(query: &str) -> Vec<String> {
        let models = catalog();
        let rows = rows(&models, &Tab::Favorites, &[], query, false);
        names(&models, &rows)
    }

    #[test]
    fn a_search_ranks_closer_matches_first_and_drops_the_rest() {
        // A version narrows the family and keeps the newest first.
        assert_eq!(search("opus 4"), ["Claude Opus 4.8", "Claude Opus 4.7"]);
        // The name whole beats a model that only starts with it.
        assert_eq!(search("gpt-6"), ["GPT-6.1 Sol", "GPT-6 Luna"]);
        assert_eq!(search("opus 5.5")[0], "Claude Opus 5.5");
        // The provider's name finds its models.
        assert_eq!(search("codex").len(), 3);
        assert!(search("zzz").is_empty());
        // Letters in order still match, after every closer match.
        assert_eq!(search("sntt"), ["Claude Sonnet 5.5"]);
    }

    #[test]
    fn a_star_wins_a_tie_but_not_a_better_match() {
        let models = catalog();
        let starred = [star("claude", "claude-opus-4.7")];
        let rows = rows(&models, &Tab::Favorites, &starred, "opus 4", false);
        assert_eq!(
            names(&models, &rows),
            ["Claude Opus 4.7", "Claude Opus 4.8"]
        );
        let rows = rows_for("opus 5.5", &models, &starred);
        assert_eq!(names(&models, &rows)[0], "Claude Opus 5.5");
    }

    fn rows_for(query: &str, models: &[ModelChoice], starred: &[ModelFavorite]) -> Vec<Row> {
        rows(models, &Tab::Favorites, starred, query, false)
    }

    #[test]
    fn a_provider_lists_its_stars_first_and_its_older_models_last() {
        let models = catalog();
        let starred = [star("claude", "claude-haiku-5.5")];
        let tab = Tab::Provider("claude".into());
        assert_eq!(
            names(&models, &rows(&models, &tab, &starred, "", false)),
            [
                "Claude Haiku 5.5",
                "Claude Opus 5.5",
                "Claude Sonnet 5.5",
                "Claude Opus 4.8",
                "Show more",
            ],
        );
        assert_eq!(
            names(&models, &rows(&models, &tab, &starred, "", true)),
            [
                "Claude Haiku 5.5",
                "Claude Opus 5.5",
                "Claude Sonnet 5.5",
                "Claude Opus 4.8",
                "Claude Opus 4.7",
                "Show less",
            ],
        );
        // A starred older model stays with the stars.
        let starred = [star("claude", "claude-opus-4.7")];
        let listed = names(&models, &rows(&models, &tab, &starred, "", false));
        assert_eq!(listed[0], "Claude Opus 4.7");
        assert!(!listed.contains(&"Show more".to_owned()));
    }

    #[test]
    fn favorites_list_stars_across_providers_in_their_order() {
        let models = catalog();
        let starred = [
            star("codex", "gpt-6-luna"),
            star("claude", "claude-sonnet-5.5"),
            // A model the server no longer lists is left out.
            star("claude", "gone"),
        ];
        assert_eq!(
            names(
                &models,
                &rows(&models, &Tab::Favorites, &starred, "", false)
            ),
            ["Claude Sonnet 5.5", "GPT-6 Luna"],
        );
    }

    #[test]
    fn starring_adds_last_once_and_unstarring_removes() {
        let one = set_favorite(&[], "claude", "opus", true);
        let two = set_favorite(&one, "codex", "sol", true);
        assert_eq!(two, [star("claude", "opus"), star("codex", "sol")]);
        // Starring again changes nothing.
        assert_eq!(set_favorite(&two, "claude", "opus", true), two);
        assert_eq!(
            set_favorite(&two, "claude", "opus", false),
            [star("codex", "sol")]
        );
        // Unstarring what is not starred changes nothing.
        assert_eq!(set_favorite(&two, "claude", "haiku", false), two);
    }

    #[test]
    fn the_picker_opens_on_favorites_only_with_a_pickable_star() {
        let models = catalog();
        assert_eq!(
            opening_tab(&models, &[star("codex", "gpt-5.5")], Some("claude")),
            Tab::Favorites
        );
        assert_eq!(
            opening_tab(&models, &[star("claude", "gone")], Some("codex")),
            Tab::Provider("codex".into())
        );
        // A provider that cannot run is not on the rail.
        assert_eq!(
            opening_tab(&models, &[], Some("cursor")),
            Tab::Provider("claude".into())
        );
    }

    #[test]
    fn the_rail_goes_around_from_favorites_through_each_provider() {
        let models = catalog();
        let codex = Tab::Provider("codex".into());
        assert_eq!(
            adjacent_tab(&models, &Tab::Favorites, true),
            Tab::Provider("claude".into())
        );
        assert_eq!(adjacent_tab(&models, &codex, true), Tab::Favorites);
        assert_eq!(adjacent_tab(&models, &Tab::Favorites, false), codex);
    }

    #[test]
    fn cmd_n_picks_the_nth_model_listed() {
        let models = catalog();
        let tab = Tab::Provider("claude".into());
        let rows = rows(&models, &tab, &[], "", false);
        assert_eq!(jump_target(&rows, 1), Some(0));
        // The Show More row is not a model.
        assert_eq!(jump_targets(&rows).len(), 4);
        assert_eq!(jump_target(&rows, 5), None);
        assert_eq!(jump_target(&rows, 0), None);
        let many: Vec<Row> = (0..12).map(Row::Model).collect();
        assert_eq!(jump_targets(&many).len(), JUMP_COUNT);
        assert_eq!(jump_target(&many, 9), Some(8));
    }

    fn descriptor(value: serde_json::Value) -> OptionDescriptor {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn speed_and_ultracode_go_in_the_bar_and_reasoning_heads_the_column() {
        let options = [
            descriptor(json!({ "id": "fastMode", "label": "Fast Mode", "type": "boolean" })),
            descriptor(
                json!({ "id": "contextWindow", "label": "Context", "type": "select",
                "options": [{ "id": "200k", "label": "200k" }] }),
            ),
            descriptor(
                json!({ "id": "effort", "label": "Reasoning", "type": "select",
                "options": [{ "id": "low", "label": "Low" }] }),
            ),
            descriptor(json!({ "id": "ultracode", "label": "Ultracode", "type": "boolean" })),
            descriptor(json!({ "id": "plan", "label": "Plan", "type": "boolean" })),
        ];
        let placed = layout(&options);
        assert_eq!(placed.speed.map(|o| o.id.as_str()), Some("fastMode"));
        assert_eq!(placed.ultracode.map(|o| o.id.as_str()), Some("ultracode"));
        assert_eq!(placed.reasoning.map(|o| o.id.as_str()), Some("effort"));
        let others: Vec<&str> = placed.others.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(others, ["contextWindow", "plan"]);
        // An agent's own reasoning control counts by its role.
        let agent = [descriptor(
            json!({ "id": "thought", "label": "Thought", "type": "select",
            "role": "reasoning", "options": [] }),
        )];
        assert!(layout(&agent).reasoning.is_some());
    }

    #[test]
    fn the_picker_does_not_offer_choices_only_the_prompt_sets() {
        let effort = descriptor(
            json!({ "id": "effort", "label": "Reasoning", "type": "select",
            "options": [{ "id": "high", "label": "High" }, { "id": "ultrathink", "label": "Ultrathink" }],
            "promptInjectedValues": ["ultrathink"] }),
        );
        let ids: Vec<&str> = offered_choices(&effort)
            .iter()
            .map(|choice| choice.id.as_str())
            .collect();
        assert_eq!(ids, ["high"]);
    }
}
