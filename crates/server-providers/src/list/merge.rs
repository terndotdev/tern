//! How a provider's new snapshot replaces its row in the list (`mergeProviderSnapshot` in
//! `ProviderRegistry.ts`): models a failed or partial check did not list stay offered, an
//! Antigravity check that cannot see the account keeps the saved one, and folder snapshots a
//! session reported stay beside the registry's own.

use serde_json::{Map, Value, json};

/// Folder snapshots a provider row keeps.
const MAX_WORKSPACE_SNAPSHOTS: usize = 16;

fn text<'a>(provider: &'a Value, key: &str) -> Option<&'a str> {
    provider.get(key).and_then(Value::as_str)
}

fn flag(provider: &Value, key: &str) -> bool {
    provider.get(key) == Some(&Value::Bool(true))
}

fn auth_status(provider: &Value) -> Option<&str> {
    provider["auth"]["status"].as_str()
}

/// `shouldRetainMissingProviderModels`: whether models the snapshot does not list stay offered.
fn retains_missing_models(provider: &Value) -> bool {
    let driver = text(provider, "driver").unwrap_or_default();
    let installed = flag(provider, "installed");
    let status = text(provider, "status").unwrap_or_default();
    match driver {
        // Only a completed ACP discovery lists the agent's sessions and models.
        "acpRegistry" => {
            !(installed
                && status == "ready"
                && provider.get("nativeSessions").is_some_and(|v| !v.is_null()))
        }
        // Claude Code keeps one gateway model cache per home, so a ready check can omit some.
        "claudeAgent" => status != "ready" || flag(provider, "modelsIncomplete"),
        "antigravity" | "codex" => {
            if !flag(provider, "enabled") || auth_status(provider) == Some("unauthenticated") {
                return false;
            }
            let antigravity = driver == "antigravity";
            let pending_sign_in =
                antigravity && status == "warning" && auth_status(provider) == Some("unknown");
            let pending_first_check =
                flag(provider, "enabled") && !installed && status == "warning";
            let incomplete =
                installed && (status == "error" || (!antigravity && status == "warning"));
            pending_sign_in || pending_first_check || incomplete
        }
        // A ready list is complete; a warning or an error keeps the old models.
        _ => !(installed && status == "ready"),
    }
}

fn has_capabilities(model: &Value) -> bool {
    model["capabilities"]["optionDescriptors"]
        .as_array()
        .is_some_and(|descriptors| !descriptors.is_empty())
}

/// `mergeProviderModels`.
fn merge_models(provider: &Value, previous: &[Value], next: &[Value]) -> Vec<Value> {
    let retain = retains_missing_models(provider);
    let update_required: Vec<&Value> = provider["updateRequiredModels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|model| &model["slug"])
        .collect();
    let unavailable_backends: Vec<&str> = provider["subProviders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|backend| {
            backend
                .get("unavailableReason")
                .is_some_and(|v| !v.is_null())
        })
        .filter_map(|backend| backend["name"].as_str())
        .collect();
    let retainable: Vec<&Value> = previous
        .iter()
        .filter(|model| {
            !flag(model, "isCustom")
                && !update_required.contains(&&model["slug"])
                && !unavailable_backends
                    .contains(&model["subProvider"].as_str().unwrap_or_default())
        })
        .collect();
    if retain && next.is_empty() && !retainable.is_empty() {
        return retainable.into_iter().cloned().collect();
    }
    let preserve_default = !next.is_empty() && !next.iter().any(|model| flag(model, "isDefault"));
    let mut merged: Vec<Value> = next
        .iter()
        .map(|model| {
            let Some(before) = previous
                .iter()
                .find(|before| before["slug"] == model["slug"])
            else {
                return model.clone();
            };
            let keep_capabilities = !has_capabilities(model) && has_capabilities(before);
            let keep_default = preserve_default && flag(before, "isDefault");
            if !keep_capabilities && !keep_default {
                return model.clone();
            }
            let mut model = model.clone();
            if keep_capabilities {
                model["capabilities"] = before["capabilities"].clone();
            }
            if keep_default {
                model["isDefault"] = json!(true);
                let mut aliases: Vec<Value> = Vec::new();
                for alias in model["aliases"]
                    .as_array()
                    .into_iter()
                    .chain(before["aliases"].as_array())
                    .flatten()
                {
                    if !aliases.contains(alias) {
                        aliases.push(alias.clone());
                    }
                }
                if !aliases.is_empty() {
                    model["aliases"] = Value::Array(aliases);
                }
            }
            model
        })
        .collect();
    if retain {
        merged.extend(
            retainable
                .into_iter()
                .filter(|model| !next.iter().any(|listed| listed["slug"] == model["slug"]))
                .cloned(),
        );
    }
    merged
}

/// `carrySavedAntigravityAccount`: an Antigravity check that only starts the agent cannot see
/// the account, so the one a sign-in verified stays, and the row counts as ready.
fn saved_antigravity_account(previous: &Value, next: &Value) -> Option<(Value, Value)> {
    let antigravity = Some("antigravity");
    if text(next, "driver") != antigravity
        || text(previous, "driver") != antigravity
        || !flag(next, "enabled")
        || auth_status(next) != Some("unknown")
        || auth_status(previous) != Some("authenticated")
        || next["auth"]
            .get("type")
            .is_some_and(|kind| kind != &previous["auth"]["type"])
        || (!flag(next, "installed") && text(next, "status") != Some("warning"))
    {
        return None;
    }
    let status = if flag(next, "installed") && text(next, "status") == Some("warning") {
        json!("ready")
    } else {
        next["status"].clone()
    };
    Some((previous["auth"].clone(), status))
}

/// `retainsReadyCatalog`: one failed check after a ready one keeps its catalog offered.
fn retains_ready_catalog(previous: &Value, next: &Value, status: &Value, models: &[Value]) -> bool {
    flag(next, "enabled")
        && flag(next, "installed")
        && matches!(status.as_str(), Some("error" | "warning"))
        && auth_status(next) != Some("unauthenticated")
        && !models.is_empty()
        && (text(previous, "status") == Some("ready")
            || (flag(previous, "modelsRetained") && previous["checkedAt"] == next["checkedAt"]))
}

/// `mergeProviderSnapshot`: `next` as the list carries it after `previous`.
pub fn merge(previous: Option<&Value>, next: &Value) -> Value {
    let Some(previous) = previous else {
        return next.clone();
    };
    let saved = saved_antigravity_account(previous, next);
    let empty = Vec::new();
    let previous_models = previous["models"].as_array().unwrap_or(&empty);
    let models = merge_models(
        next,
        previous_models,
        next["models"].as_array().unwrap_or(&empty),
    );
    // Folder catalogs were read against the old models, so every folder reads them again.
    let previous_folders: Option<Vec<Value>> =
        previous["workspaceSnapshots"].as_array().map(|folders| {
            if models == *previous_models {
                folders.clone()
            } else {
                folders
                    .iter()
                    .map(|folder| {
                        let mut folder = folder.clone();
                        folder["modelsPending"] = json!(true);
                        folder
                    })
                    .collect()
            }
        });
    let next_folders = next["workspaceSnapshots"].as_array();
    let folders = match next_folders {
        Some(next_folders)
            if flag(next, "enabled")
                && auth_status(next) != Some("unauthenticated")
                && (flag(next, "installed") || text(next, "status") != Some("error")) =>
        {
            let mut folders: Vec<Value> = previous_folders
                .unwrap_or_default()
                .into_iter()
                .filter(|folder| {
                    !next_folders
                        .iter()
                        .any(|listed| listed["cwd"] == folder["cwd"])
                })
                .chain(next_folders.iter().cloned())
                .collect();
            let excess = folders.len().saturating_sub(MAX_WORKSPACE_SNAPSHOTS);
            folders.drain(..excess);
            Some(folders)
        }
        Some(next_folders) => Some(next_folders.clone()),
        None => previous_folders,
    };

    let mut merged: Map<String, Value> = next.as_object().cloned().unwrap_or_default();
    let status = match &saved {
        Some((auth, status)) => {
            if status == "ready" {
                merged.shift_remove("message");
            }
            merged.insert("auth".into(), auth.clone());
            merged.insert("status".into(), status.clone());
            status.clone()
        }
        None => next["status"].clone(),
    };
    let retained = retains_ready_catalog(previous, next, &status, &models);
    merged.insert("models".into(), Value::Array(models));
    if retained {
        merged.insert("modelsRetained".into(), json!(true));
    } else {
        merged.shift_remove("modelsRetained");
    }
    if let Some(folders) = folders {
        merged.insert("workspaceSnapshots".into(), Value::Array(folders));
    }
    if next.get("workspaceRescannedAt").is_none()
        && let Some(rescanned) = previous.get("workspaceRescannedAt")
    {
        merged.insert("workspaceRescannedAt".into(), rescanned.clone());
    }
    Value::Object(merged)
}

#[cfg(test)]
mod tests;
