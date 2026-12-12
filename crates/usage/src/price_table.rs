//! A draft for one server. Save sends only the entries that changed.

use std::collections::{BTreeMap, BTreeSet};

use tern_protocol::usage::{UsageModelPrices, UsageModelPricesPatch};

use crate::price_form::{RateError, Rates, trim};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    pub model: String,
    pub alias: String,
    pub rates: Rates,
    pub reset: bool,
    saved: bool,
}

impl Row {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    pub fn is_saved(&self) -> bool {
        self.saved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowError {
    ModelRequired,
    DuplicateModel,
    Rate(RateError),
    MappingCycle,
}

pub fn rows(saved: &UsageModelPrices) -> Vec<Row> {
    saved
        .usage_price_overrides
        .keys()
        .chain(saved.usage_model_aliases.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|model| Row {
            model: model.clone(),
            alias: saved
                .usage_model_aliases
                .get(model)
                .cloned()
                .unwrap_or_default(),
            rates: Rates::from_price(saved.usage_price_overrides.get(model)),
            saved: true,
            reset: false,
        })
        .collect()
}

/// Either returns one atomic settings patch or errors keyed by row position.
pub fn changes(
    saved: &UsageModelPrices,
    rows: &[Row],
) -> Result<UsageModelPricesPatch, BTreeMap<usize, RowError>> {
    let mut model_rows = BTreeMap::new();
    let mut prices = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut errors = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let model = trim(&row.model);
        if model.is_empty() {
            errors.insert(index, RowError::ModelRequired);
            continue;
        }
        if let Some(previous) = model_rows.insert(model, index) {
            errors.insert(previous, RowError::DuplicateModel);
            errors.insert(index, RowError::DuplicateModel);
            continue;
        }
        let price = saved.usage_price_overrides.get(model);
        let alias = saved.usage_model_aliases.get(model).map(String::as_str);
        let target = trim(&row.alias);
        if row.reset {
            if price.is_some() {
                prices.insert(model.to_owned(), None);
            }
            if alias.is_some() {
                aliases.insert(model.to_owned(), None);
            }
        } else if !target.is_empty() {
            if Some(target) != alias {
                aliases.insert(model.to_owned(), Some(target.to_owned()));
                if price.is_some() {
                    prices.insert(model.to_owned(), None);
                }
            }
        } else if alias.is_some() && row.rates.is_blank() {
            aliases.insert(model.to_owned(), None);
        } else {
            match row.rates.parse(price) {
                Ok(parsed) => {
                    if Some(&parsed) != price {
                        prices.insert(model.to_owned(), Some(parsed));
                    }
                    if alias.is_some() {
                        aliases.insert(model.to_owned(), None);
                    }
                }
                Err(error) => {
                    errors.insert(index, RowError::Rate(error));
                }
            }
        }
    }

    if !aliases.is_empty() {
        let mut final_aliases: BTreeMap<&str, &str> = saved
            .usage_model_aliases
            .iter()
            .map(|(model, target)| (model.as_str(), target.as_str()))
            .collect();
        for (model, target) in &aliases {
            if let Some(target) = target {
                final_aliases.insert(model, target);
            } else {
                final_aliases.remove(model.as_str());
            }
        }
        for model in cyclic_paths(&final_aliases) {
            if let Some(&index) = model_rows.get(model) {
                errors.entry(index).or_insert(RowError::MappingCycle);
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(UsageModelPricesPatch {
        usage_price_overrides: (!prices.is_empty()).then_some(prices),
        usage_model_aliases: (!aliases.is_empty()).then_some(aliases),
    })
}

/// Mark models whose final mapping leads to a cycle, visiting each link once.
fn cyclic_paths<'a>(aliases: &BTreeMap<&'a str, &'a str>) -> BTreeSet<&'a str> {
    let mut visited = BTreeMap::new();
    for &model in aliases.keys() {
        let mut path = Vec::new();
        let mut current = model;
        let cyclic = loop {
            if let Some(&cyclic) = visited.get(current) {
                break cyclic;
            }
            let Some(&target) = aliases.get(current) else {
                break false;
            };
            visited.insert(current, true);
            path.push(current);
            current = target;
        };
        for model in path {
            visited.insert(model, cyclic);
        }
    }
    visited
        .into_iter()
        .filter_map(|(model, cyclic)| cyclic.then_some(model))
        .collect()
}

#[cfg(test)]
mod tests;
