//! A driver's models as the manifest lists them (`ProviderCatalog` in
//! `provider-core/src/server/ModelCatalog.ts`), and how a driver's snapshot takes them: which
//! models are legacy and which is the default.

use serde_json::{Map, Value, json};

/// How long a model released lately shows as new.
const NEW_BADGE: i64 = 7 * 24 * 60 * 60 * 1000;

/// One model of a catalog (`ProviderCatalogModel`).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogModel {
    pub slug: String,
    pub name: String,
    pub short_name: Option<String>,
    pub sub_provider: Option<String>,
    pub aliases: Option<Vec<Value>>,
    pub legacy: bool,
    pub new: bool,
    /// The profile's capabilities, or `null`.
    pub capabilities: Value,
    /// What the model says to its adapter (`adapter`), and what its profile says
    /// (`profileAdapter`).
    pub adapter: Value,
    pub profile_adapter: Value,
}

/// A driver's catalog (`ProviderCatalog`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    pub models: Vec<CatalogModel>,
    pub default_chat_model: Option<String>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `resolveProviderCatalog`: `driver`'s catalog in `manifest` at `now_millis`, or none when the
/// manifest has none or it repeats a slug or names a missing profile or default.
pub fn resolve(manifest: &Value, driver: &str, now_millis: i64) -> Option<Catalog> {
    let catalog = manifest["providers"].get(driver)?;
    let mut models: Vec<CatalogModel> = Vec::new();
    for entry in catalog["models"].as_array()? {
        let slug = entry["slug"].as_str()?.to_owned();
        if models.iter().any(|model| model.slug == slug) {
            return None;
        }
        let profile = match entry["profile"].as_str() {
            Some(profile) => Some(catalog["profiles"].get(profile)?),
            None => None,
        };
        let released = entry["releasedAt"]
            .as_str()
            .and_then(tern_server_wire::time::parse_millis);
        let current = entry["status"] == "current";
        models.push(CatalogModel {
            name: entry["name"].as_str().unwrap_or(&slug).to_owned(),
            slug,
            short_name: text(entry, "shortName"),
            sub_provider: text(entry, "subProvider"),
            aliases: entry["aliases"].as_array().cloned(),
            legacy: entry["status"] == "legacy",
            new: current
                && released.is_some_and(|released| {
                    now_millis >= released && now_millis - released < NEW_BADGE
                }),
            capabilities: profile
                .and_then(|profile| profile.get("capabilities"))
                .cloned()
                .unwrap_or(Value::Null),
            adapter: entry.get("adapter").cloned().unwrap_or(Value::Null),
            profile_adapter: profile
                .and_then(|profile| profile.get("adapter"))
                .cloned()
                .unwrap_or(Value::Null),
        });
    }
    let default_chat_model = catalog["defaults"]["chat"].as_str().map(str::to_owned);
    if let Some(default) = &default_chat_model
        && !models.iter().any(|model| &model.slug == default)
    {
        return None;
    }
    Some(Catalog {
        models,
        default_chat_model,
    })
}

impl Catalog {
    /// `catalogServerModel`: `model` as a snapshot lists it (`ServerProviderModel`).
    pub fn server_model(&self, model: &CatalogModel) -> Value {
        let mut listed = Map::new();
        listed.insert("slug".into(), json!(model.slug));
        listed.insert("name".into(), json!(model.name));
        if let Some(short_name) = &model.short_name {
            listed.insert("shortName".into(), json!(short_name));
        }
        if let Some(sub_provider) = &model.sub_provider {
            listed.insert("subProvider".into(), json!(sub_provider));
        }
        if let Some(aliases) = &model.aliases {
            listed.insert("aliases".into(), json!(aliases));
        }
        if model.new {
            listed.insert("badge".into(), json!("new"));
        }
        listed.insert("isCustom".into(), json!(false));
        if self.default_chat_model.as_deref() == Some(model.slug.as_str()) {
            listed.insert("isDefault".into(), json!(true));
        }
        if model.legacy {
            listed.insert("isLegacy".into(), json!(true));
        }
        listed.insert("capabilities".into(), model.capabilities.clone());
        Value::Object(listed)
    }

    /// The model listed as `slug`, else the one of the same `family`.
    fn entry(&self, slug: &str, family: &dyn Fn(&str) -> String) -> Option<&CatalogModel> {
        self.models
            .iter()
            .find(|model| model.slug == slug)
            .or_else(|| self.models.iter().find(|model| model.slug == family(slug)))
    }
}

/// How a driver tells a model's family (`CatalogMatching.family`); the slug itself by default.
pub fn same_slug(slug: &str) -> String {
    slug.to_owned()
}

fn flag(model: &Value, key: &str) -> bool {
    model[key] == true
}

/// `classifyCatalogModels`: each listed model is legacy exactly when the catalog says so.
/// Custom models stay as they are.
pub fn classify(models: &mut [Value], catalog: Option<&Catalog>, family: &dyn Fn(&str) -> String) {
    for model in models.iter_mut() {
        if flag(model, "isCustom") {
            continue;
        }
        let legacy = catalog
            .and_then(|catalog| catalog.entry(model["slug"].as_str().unwrap_or_default(), family))
            .is_some_and(|entry| entry.legacy);
        if let Some(object) = model.as_object_mut() {
            if legacy {
                object.insert("isLegacy".into(), json!(true));
            } else {
                object.shift_remove("isLegacy");
            }
        }
    }
}

/// `applyCatalogDefault`: the catalog's default becomes the default, taking the aliases of the
/// one before it.
pub fn apply_default(
    models: &mut [Value],
    catalog: Option<&Catalog>,
    family: Option<&dyn Fn(&str) -> String>,
) {
    let Some(requested) = catalog.and_then(|catalog| catalog.default_chat_model.as_deref()) else {
        return;
    };
    let slug = models
        .iter()
        .find(|model| model["slug"] == requested)
        .or_else(|| {
            let family = family?;
            models.iter().find(|model| {
                !flag(model, "isCustom")
                    && family(model["slug"].as_str().unwrap_or_default()) == family(requested)
            })
        })
        .and_then(|model| model["slug"].as_str())
        .map(str::to_owned);
    let Some(slug) = slug else { return };
    let Some(previous) = models
        .iter()
        .position(|model| flag(model, "isDefault") && model["slug"] != slug.as_str())
    else {
        return;
    };
    let moved: Vec<Value> = models[previous]["aliases"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(object) = models[previous].as_object_mut() {
        object.shift_remove("isDefault");
        object.shift_remove("aliases");
    }
    if let Some(model) = models
        .iter_mut()
        .find(|model| model["slug"] == slug.as_str())
    {
        let mut aliases: Vec<Value> = model["aliases"].as_array().cloned().unwrap_or_default();
        for alias in moved {
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        model["isDefault"] = json!(true);
        if !aliases.is_empty() {
            model["aliases"] = Value::Array(aliases);
        }
    }
}

/// `applyModelCatalog`: the snapshot's models classified and defaulted by the catalog, without
/// the update-required ones a driver lists apart.
pub fn apply(
    snapshot: &mut Value,
    catalog: Option<&Catalog>,
    family: Option<&dyn Fn(&str) -> String>,
) {
    if let Some(object) = snapshot.as_object_mut() {
        object.shift_remove("updateRequiredModels");
    }
    let Some(models) = snapshot["models"].as_array_mut() else {
        return;
    };
    classify(models, catalog, family.unwrap_or(&same_slug));
    apply_default(models, catalog, family);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Value {
        json!({ "providers": { "fake": {
            "defaults": { "chat": "b" },
            "profiles": { "p": { "capabilities": { "optionDescriptors": [] }, "adapter": { "x": 1 } } },
            "models": [
                { "slug": "a", "name": "A", "status": "legacy" },
                { "slug": "b", "name": "B", "status": "current", "profile": "p",
                  "releasedAt": "2026-12-08T00:00:00Z" },
            ],
        } } })
    }

    #[test]
    fn a_catalog_reads_its_models_and_badges_the_new_ones() {
        let now = tern_server_wire::time::parse_millis("2026-12-10T00:00:00Z").unwrap();
        let catalog = resolve(&manifest(), "fake", now).unwrap();
        let b = catalog.server_model(&catalog.models[1]);
        assert_eq!(
            b,
            json!({ "slug": "b", "name": "B", "badge": "new", "isCustom": false, "isDefault": true,
                    "capabilities": { "optionDescriptors": [] } })
        );
        assert_eq!(catalog.server_model(&catalog.models[0])["isLegacy"], true);
        let later = now + NEW_BADGE;
        assert!(!resolve(&manifest(), "fake", later).unwrap().models[1].new);

        let mut broken = manifest();
        broken["providers"]["fake"]["models"][0]["profile"] = json!("missing");
        assert_eq!(resolve(&broken, "fake", now), None);
        assert_eq!(resolve(&manifest(), "other", now), None);
    }

    #[test]
    fn the_catalogs_default_takes_over_the_old_defaults_aliases() {
        let catalog = resolve(&manifest(), "fake", 0).unwrap();
        let mut snapshot = json!({
            "updateRequiredModels": [{ "slug": "c" }],
            "models": [
                { "slug": "a", "isDefault": true, "aliases": ["default"] },
                { "slug": "b", "isLegacy": true },
                { "slug": "mine", "isCustom": true, "isLegacy": true },
            ],
        });
        apply(&mut snapshot, Some(&catalog), None);
        assert_eq!(
            snapshot,
            json!({ "models": [
                { "slug": "a", "isLegacy": true },
                { "slug": "b", "isDefault": true, "aliases": ["default"] },
                { "slug": "mine", "isCustom": true, "isLegacy": true },
            ] })
        );
    }
}
