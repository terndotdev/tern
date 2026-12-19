//! The per-server usage price and alias maps, edited one model at a time.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;

use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use tern_protocol::usage::{UsageModelPriceOverride, UsageModelPrices};
use tern_server_wire::schema::js_trim;

const PRICES: &str = "usagePriceOverrides";
const ALIASES: &str = "usageModelAliases";

type Rows<T> = BTreeMap<String, Option<T>>;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Patch {
    #[serde(default, deserialize_with = "changes")]
    usage_price_overrides: Option<Rows<UsageModelPriceOverride>>,
    #[serde(default, deserialize_with = "changes")]
    usage_model_aliases: Option<Rows<String>>,
    #[serde(flatten)]
    pub(super) other: Map<String, Value>,
}

/// Read the wire map directly so even identical JSON keys cannot silently overwrite a row.
fn changes<'de, D, T>(deserializer: D) -> Result<Option<Rows<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Entries<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
        type Value = Option<Rows<T>>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object keyed by model ID")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut rows = BTreeMap::new();
            while let Some((key, row)) = map.next_entry::<String, Option<T>>()? {
                let key = model_id(&key).map_err(A::Error::custom)?;
                if rows.insert(key.to_owned(), row).is_some() {
                    return Err(A::Error::custom(
                        "Each model ID may only appear once per map.",
                    ));
                }
            }
            Ok(Some(rows))
        }
    }

    deserializer.deserialize_map(Entries(PhantomData))
}

fn model_id(value: &str) -> Result<&str, &'static str> {
    let value = js_trim(value);
    if value.is_empty() {
        Err("Enter a model ID.")
    } else {
        Ok(value)
    }
}

/// Hand-edited settings may contain an invalid row. Keep the remaining valid rows usable.
fn prices(settings: &Value) -> BTreeMap<String, UsageModelPriceOverride> {
    rows(&settings[PRICES], |row| {
        serde_json::from_value(row.clone()).ok()
    })
}

fn aliases(settings: &Value) -> BTreeMap<String, String> {
    rows(&settings[ALIASES], |row| {
        row.as_str()
            .and_then(|value| model_id(value).ok())
            .map(str::to_owned)
    })
}

fn rows<T>(source: &Value, parse: impl Fn(&Value) -> Option<T>) -> BTreeMap<String, T> {
    source
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, row)| Some((model_id(key).ok()?.to_owned(), parse(row)?)))
        .collect()
}

pub(super) fn normalize(settings: &mut Value) {
    settings[PRICES] = json!(prices(settings));
    settings[ALIASES] = json!(aliases(settings));
}

pub(super) fn for_summary(settings: &Value) -> UsageModelPrices {
    UsageModelPrices {
        usage_price_overrides: prices(settings),
        usage_model_aliases: resolve(&aliases(settings)),
    }
}

impl Patch {
    pub(super) fn is_empty(&self) -> bool {
        self.other.is_empty()
            && self.usage_price_overrides.is_none()
            && self.usage_model_aliases.is_none()
    }

    pub(super) fn apply(
        &self,
        current: &Value,
    ) -> Result<Vec<(&'static str, Value)>, &'static str> {
        let mut changed = Vec::new();
        if let Some(changes) = &self.usage_price_overrides {
            let mut prices = prices(current);
            for (key, price) in changes {
                if let Some(price) = price {
                    prices.insert(key.clone(), price.clone());
                } else {
                    prices.remove(key);
                }
            }
            changed.push((PRICES, json!(prices)));
        }
        if let Some(changes) = &self.usage_model_aliases {
            let mut aliases = aliases(current);
            for (key, target) in changes {
                if let Some(target) = target {
                    aliases.insert(key.clone(), model_id(target)?.to_owned());
                } else {
                    aliases.remove(key);
                }
            }
            if resolve(&aliases).len() != aliases.len() {
                return Err("Model mappings cannot form a cycle.");
            }
            changed.push((ALIASES, json!(aliases)));
        }
        Ok(changed)
    }
}

/// Resolve each chain once. A missing terminal marks a cycle and any path into it.
fn resolve(aliases: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut terminals = HashMap::new();
    for model in aliases.keys() {
        let mut path = Vec::new();
        let mut target = model.as_str();
        let terminal = loop {
            if let Some(held) = terminals.get(target) {
                break *held;
            }
            let Some(next) = aliases.get(target) else {
                break Some(target);
            };
            terminals.insert(target, None);
            path.push(target);
            target = next;
        };
        for model in path {
            terminals.insert(model, terminal);
        }
    }
    terminals
        .into_iter()
        .filter_map(|(model, target)| Some((model.to_owned(), target?.to_owned())))
        .collect()
}

#[cfg(test)]
mod tests;
