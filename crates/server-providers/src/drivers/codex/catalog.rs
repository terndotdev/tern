//! Codex's models against the manifest (`codexModelCatalog.ts`): which are legacy, and the
//! current models the installed CLI is too old to list.

use serde_json::{Value, json};
use tern_server_codex::provider::models::family;
use tern_server_provider::semver;

use crate::manifest::catalog::{self, Catalog};

/// `codexUpdateRequiredModels`: Codex lists only the models its version knows, so a current
/// model it misses and that needs a newer Codex is shown apart.
fn update_required(catalog: Option<&Catalog>, draft: &Value) -> Vec<Value> {
    let Some(catalog) = catalog else {
        return Vec::new();
    };
    let Some(version) = draft["version"]
        .as_str()
        .map(|version| version.strip_prefix('v').unwrap_or(version))
        .filter(|version| semver::is_version(version))
    else {
        return Vec::new();
    };
    let discovered: Vec<String> = draft["models"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| family(model["slug"].as_str().unwrap_or_default()))
        .collect();
    catalog
        .models
        .iter()
        .filter(|entry| !entry.legacy && !discovered.contains(&family(&entry.slug)))
        .filter_map(|entry| {
            let minimum = entry.adapter["codex"]["minVersion"]
                .as_str()
                .map(str::trim)
                .filter(|minimum| !minimum.is_empty() && semver::is_version(minimum))?;
            if semver::compare(version, minimum) != std::cmp::Ordering::Less {
                return None;
            }
            let mut model = json!({ "slug": entry.slug, "name": entry.name });
            if entry.new {
                model["badge"] = json!("new");
            }
            model["minVersion"] = json!(minimum);
            Some(model)
        })
        .collect()
}

/// `applyCodexModelCatalog`.
pub fn apply(draft: &mut Value, catalog: Option<&Catalog>) {
    let required = update_required(catalog, draft);
    let family = |slug: &str| family(slug);
    catalog::apply(draft, catalog, Some(&family));
    if !required.is_empty() {
        draft["updateRequiredModels"] = Value::Array(required);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_cli_lists_the_current_models_it_cannot_run_apart() {
        let catalog = catalog::resolve(crate::manifest::bundled(), "codex", 0).unwrap();
        let mut draft = json!({
            "version": "v0.153.0",
            "models": [
                { "slug": "openai.gpt-6-astra", "isCustom": false },
                { "slug": "gpt-5.5", "isCustom": false },
                { "slug": "mine", "isCustom": true, "isLegacy": true },
            ],
        });
        apply(&mut draft, Some(&catalog));
        let required: Vec<&str> = draft["updateRequiredModels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["minVersion"].as_str().unwrap())
            .collect();
        assert!(required.iter().all(|minimum| *minimum == "0.155.0"));
        assert_eq!(draft["models"][1]["isLegacy"], true);
        assert!(draft["models"][0].get("isLegacy").is_none());
        assert_eq!(draft["models"][2]["isLegacy"], true);

        let mut unknown = json!({ "version": "nightly", "models": [] });
        apply(&mut unknown, Some(&catalog));
        assert!(unknown.get("updateRequiredModels").is_none());
    }
}
