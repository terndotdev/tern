//! The local project launch tool. It validates client-selected locations before handing them
//! to the ordinary launch service.
use serde_json::{Value, json};
use tern_server_files::node;
use tern_server_threads::threads::Answer;
use tern_server_threads::turns::{intake::model_selection, selection::SESSION_MODE_OPTIONS};
use tern_server_vcs::worktrees::project_setting;
use tern_server_wire::encoding::sha256_hex;

use super::{AgentTools, ToolResult, answer, command_id, remembered_options, text};

impl AgentTools<'_> {
    pub(crate) async fn launch(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(true).await?;
        let limit = self.caller.limit(&caller);
        let prompt = text(input, "message");
        let attachments = input
            .get("attachments")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let has_attachments = attachments
            .as_array()
            .is_some_and(|items| !items.is_empty());
        if input["generateTitle"] == true && prompt.trim().is_empty() && !has_attachments {
            return Err(
                "Title generation requires a message or attachments. No thread was created."
                    .to_owned(),
            );
        }
        if input.get("outputSchema").is_some() && prompt.trim().is_empty() {
            return Err("outputSchema needs a message that asks for the result.".to_owned());
        }
        let scratch = input["scratch"] == true;
        if scratch && (input.get("projectId").is_some() || input.get("workspaceStrategy").is_some())
        {
            return Err("scratch:true picks its own project and folder; omit projectId and workspaceStrategy.".to_owned());
        }
        let no_project = if scratch {
            let ensured = self.projects.ensure_scratch().await;
            Some(ensured.map_err(|error| error.to_string())?)
        } else {
            None
        };
        let id = no_project
            .as_deref()
            .or_else(|| input["projectId"].as_str())
            .or_else(|| caller["projectId"].as_str())
            .ok_or_else(|| {
                "Pass projectId, or scratch:true for a thread without a project: this MCP client is not running inside a tern thread.".to_owned()
            })?;
        let command = input["clientRequestId"]
            .as_str()
            .map_or_else(command_id, |key| {
                let digest =
                    sha256_hex(json!([self.caller.namespace(), key]).to_string().as_bytes());
                format!("mcp:launch:{digest}")
            });
        let earlier = if input["clientRequestId"].is_string() {
            self.shell(&command).await?
        } else {
            Value::Null
        };
        let replaying = !earlier.is_null() && earlier["deletedAt"].is_null();
        if replaying && earlier["projectId"] != id {
            return Err("A launch retry must use the original project.".to_owned());
        }
        let mut strategy = input
            .get("workspaceStrategy")
            .cloned()
            .unwrap_or_else(|| json!({"type": "root"}));
        let project = if !replaying || strategy["type"] == "existing_worktree" {
            self.project(id).await?
        } else {
            Value::Null
        };
        let root = text(&project, "workspaceRoot");
        if strategy["type"] == "existing_worktree" {
            let path = text(&strategy, "worktreePath").to_owned();
            strategy["worktreePath"] = json!(registered_worktree(root.to_owned(), path).await?);
        } else if !scratch && input.get("workspaceStrategy").is_none() && !replaying {
            // The launch gives a thread of the No project a folder of its own, whatever new
            // threads of a project default to.
            let mode = project["defaultThreadEnvMode"]
                .as_str()
                .or_else(|| project_setting(self.settings, id, "defaultThreadEnvMode").as_str());
            if mode == Some("worktree")
                || mode.is_none()
                    && default_env_mode(root.to_owned()).await.as_deref() == Some("worktree")
            {
                strategy = default_worktree(root.to_owned()).await?;
            }
        }
        if strategy["type"] == "worktree" && !replaying {
            if !strategy["startFromOrigin"].is_boolean() {
                strategy["startFromOrigin"] = json!(
                    project_setting(self.settings, id, "newWorktreesStartFromOrigin") == true
                );
            }
            let checked = self
                .threads
                .check_launch_base(&json!({"projectId": id, "workspaceStrategy": strategy}))
                .await;
            if let Answer::Exit(Err(error)) = checked {
                let hint = match error["_tag"].as_str() {
                    Some("ThreadLaunchNotRepositoryError") => {
                        "Use workspaceStrategy: {type: \"root\"}, or pass the projectId of a Git repository."
                    }
                    Some("ThreadLaunchFolderMissingError") => {
                        "Only the user can change a project's folder, so ask them to."
                    }
                    Some("ThreadLaunchBranchExistsError") => {
                        "Pass a branch name that does not exist yet, or omit branch to get a generated name."
                    }
                    _ if strategy["startFromOrigin"] == true => {
                        "Pass a branch, tag, or commit that exists there; no remote of the project has it either."
                    }
                    _ => {
                        "Pass a branch, tag, or commit that exists there, or set startFromOrigin:true if it exists only on a remote."
                    }
                };
                return Err(format!(
                    "{} No thread was created. {hint}",
                    text(&error, "message")
                ));
            }
        }
        let requested_runtime = input["runtimeMode"]
            .as_str()
            .filter(|mode| *mode != "inherit");
        let requested_interaction = input["interactionMode"]
            .as_str()
            .filter(|mode| *mode != "inherit");
        // Settings / New Thread, held to the parent's ceiling: a broader saved mode falls back
        // to the parent's own.
        let default_runtime = new_thread_setting(self.settings, &project, id, "defaultRuntimeMode")
            .and_then(Value::as_str)
            .filter(|mode| limit.exceeded(mode, "plan").is_none());
        let mut runtime = requested_runtime
            .or(default_runtime)
            .unwrap_or(&limit.runtime_mode);
        let interaction = requested_interaction.unwrap_or(&limit.interaction_mode);
        match limit.exceeded(runtime, interaction) {
            Some("runtime") => {
                return Err(format!(
                    "Child runtime mode {runtime} is broader than parent mode {}.",
                    limit.runtime_mode
                ));
            }
            Some(_) => {
                return Err(format!(
                    "Child interaction mode {interaction} is broader than parent mode {}.",
                    limit.interaction_mode
                ));
            }
            None => {}
        }
        let requested_model = input.get("modelSelection").filter(|model| !model.is_null());
        let default_model =
            new_thread_setting(self.settings, &project, id, "defaultModelSelection");
        // Settings / New Thread wins over a model the agent names only when the user asked for
        // it; otherwise it fills in for an omitted one before the caller's own model does.
        let chosen = if enforces_new_thread_defaults(self.settings) {
            default_model.or(requested_model)
        } else {
            requested_model.or(default_model)
        };
        let requested_used = chosen.is_some() && chosen == requested_model;
        let model = if replaying {
            &earlier["modelSelection"]
        } else {
            chosen
                .or_else(|| {
                    caller
                        .get("modelSelection")
                        .filter(|model| !model.is_null())
                })
                .unwrap_or(&Value::Null)
        };
        if model.is_null() {
            return Err("Pass modelSelection: the project has no default model. orchestrator_capabilities lists providers and models.".to_owned());
        }
        // Check the same option IDs and values the launch service will consume, including
        // selections expressed as an object by MCP clients.
        let mut model = model_selection(Some(model))
            .map_err(|_| "The model selection is invalid.".to_owned())?;
        let provider = self
            .providers
            .as_array()
            .into_iter()
            .flatten()
            .find(|provider| provider["instanceId"] == model["instanceId"]);
        if !replaying {
            let modes = provider
                .and_then(|provider| provider["supportedRuntimeModes"].as_array())
                .filter(|modes| !modes.is_empty());
            if let Some(modes) = modes
                && !modes.iter().any(|mode| mode == runtime)
            {
                if requested_runtime.is_some() {
                    let names = modes
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!(
                        "Provider {} does not offer runtime mode {runtime}, so it would run as approval-required. Use one of: {names}.",
                        text(&model, "instanceId")
                    ));
                }
                let orders = [
                    "full-access",
                    "auto",
                    "auto-accept-edits",
                    "approval-required",
                ];
                runtime = orders
                    .into_iter()
                    .find(|mode| {
                        limit.exceeded(mode, "plan").is_none()
                            && modes.iter().any(|supported| supported == mode)
                    })
                    .unwrap_or("approval-required");
            }
            // A saved default is held to the caller's ceiling as a named model is, so an option
            // that sets the agent's own mode cannot reach past the caller through it.
            if chosen.is_some() {
                let held = model_selection(caller.get("modelSelection")).ok();
                check_model(&model, provider, held.as_ref(), &limit.runtime_mode).map_err(
                    |error| {
                        if requested_used {
                            error
                        } else {
                            format!(
                                "The model in Settings / New Thread cannot start this thread: {error}"
                            )
                        }
                    },
                )?;
            }
            remembered_options::fill(&mut model, self.settings, provider);
        }
        let title = text(input, "title")
            .lines()
            .next()
            .unwrap_or_default()
            .trim();
        let mut launch = json!({
            "commandId": command, "threadId": command, "projectId": id, "title": title,
            "modelSelection": model, "runtimeMode": runtime, "interactionMode": interaction,
            "workspaceStrategy": strategy, "createdBy": "agent", "creationSource": "mcp",
        });
        if let Some(generate) = input.get("generateTitle") {
            launch["generateTitle"] = generate.clone();
        }
        if input["generateTitle"] != true {
            launch["titleRenamed"] = json!(true);
        }
        if let Some(overrides) = caller.get("toolOverrides") {
            launch["toolOverrides"] = overrides.clone();
        }
        if !prompt.trim().is_empty() || has_attachments {
            let mut initial =
                json!({"messageId": command, "text": prompt, "attachments": attachments});
            if let Some(sender) = self.caller.thread_id() {
                initial["senderThreadId"] = json!(sender);
            }
            if let Some(schema) = input.get("outputSchema") {
                initial["outputSchema"] = schema.clone();
            }
            launch["initialMessage"] = initial;
        }
        let launched = answer(self.threads.launch_agent(&launch).await)?;
        let projection = &launched["projection"];
        let thread = &projection["thread"];
        let run = projection["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|run| run["userMessageId"] == command);
        Ok(json!({
            "threadId": thread["id"], "link": self.link(&command, text(thread, "title")),
            "projectId": thread["projectId"], "modelSelection": thread["modelSelection"],
            "runId": run.map_or(&Value::Null, |run| &run["id"]),
            "status": run.map_or(&Value::Null, |run| &run["status"]),
        }))
    }
}

/// Whether Settings / New Thread holds the threads agents launch to its model even when the
/// agent names one.
pub(crate) fn enforces_new_thread_defaults(settings: &Value) -> bool {
    settings["enforceNewThreadDefaultsForAgents"] == true
}

/// A Settings / New Thread value for new threads of the project `id`: the project's own, then
/// the server's. `None` when neither sets one.
pub(crate) fn new_thread_setting<'a>(
    settings: &'a Value,
    project: &'a Value,
    id: &str,
    key: &str,
) -> Option<&'a Value> {
    [&project[key], project_setting(settings, id, key)]
        .into_iter()
        .find(|value| !value.is_null())
}

async fn registered_worktree(root: String, requested: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let args = ["worktree", "list", "--porcelain", "-z"];
        let output = tern_server_vcs::git::Call::new("mcp.projectWorktree", &root, &args)
            .checked()
            .run()
            .ok()?;
        let requested = tern_server_files::canonicalize(requested).ok()?;
        output
            .stdout
            .split('\0')
            .filter_map(|line| line.strip_prefix("worktree "))
            .find(|path| {
                tern_server_files::canonicalize(path).is_ok_and(|actual| actual == requested)
            })
            // Git prints `/` on Windows too, where a thread's folder is kept as the OS writes it.
            .map(node::normalize)
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| {
        "worktreePath must be one of the project's git worktrees. tern_worktree_list shows them."
            .to_owned()
    })
}

pub(crate) fn check_model(
    model: &Value,
    provider: Option<&Value>,
    held: Option<&Value>,
    runtime: &str,
) -> Result<(), String> {
    let known = provider
        .and_then(|provider| provider["models"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let chosen = known.iter().find(|candidate| {
        candidate["slug"] == model["model"]
            || candidate["aliases"].as_array().is_some_and(|aliases| {
                aliases
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|alias| alias.eq_ignore_ascii_case(text(model, "model")))
            })
    });
    if !known.is_empty() && chosen.is_none() {
        let choices = known
            .iter()
            .filter_map(|model| model["slug"].as_str())
            .take(8)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Model {} is not advertised by provider {}. Advertised models: {choices}.",
            text(model, "model"),
            text(model, "instanceId")
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for option in model["options"].as_array().into_iter().flatten() {
        let id = text(option, "id");
        if !seen.insert(id) {
            return Err(format!("Option {id} was specified more than once."));
        }
        let mode = SESSION_MODE_OPTIONS.contains(&id)
            || known.iter().any(|model| {
                model["capabilities"]["optionDescriptors"]
                    .as_array()
                    .is_some_and(|descriptors| {
                        descriptors.iter().any(|descriptor| {
                            descriptor["id"] == id && descriptor["role"] == "mode"
                        })
                    })
            });
        let already_held = held.is_some_and(|held| {
            held["instanceId"] == model["instanceId"]
                && held["options"]
                    .as_array()
                    .is_some_and(|options| options.contains(option))
        });
        if mode && runtime != "full-access" && !already_held {
            return Err(format!(
                "Option {id} sets the agent's own mode, which tern cannot hold to {runtime}. Only a full-access caller may set it; leave it out."
            ));
        }
        if let Some(descriptors) =
            chosen.and_then(|model| model["capabilities"]["optionDescriptors"].as_array())
        {
            let descriptor = descriptors
                .iter()
                .find(|descriptor| descriptor["id"] == id)
                .ok_or_else(|| {
                    format!("Unknown option {id} for model {}.", text(model, "model"))
                })?;
            match text(descriptor, "type") {
                "boolean" if !option["value"].is_boolean() => {
                    return Err(format!("Option {id} expects a boolean value."));
                }
                "select"
                    if !descriptor["options"].as_array().is_some_and(|options| {
                        options.iter().any(|known| known["id"] == option["value"])
                    }) =>
                {
                    return Err(format!(
                        "Option {id} is not supported by model {}.",
                        text(model, "model")
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

async fn default_env_mode(root: String) -> Option<String> {
    tokio::task::spawn_blocking(move || {
        let text = tern_server_files::project_file::read(std::path::Path::new(&root))?;
        let value: Value = serde_json::from_str(&text).ok()?;
        value["defaultThreadEnvMode"].as_str().map(str::to_owned)
    })
    .await
    .ok()
    .flatten()
}

async fn default_worktree(root: String) -> ToolResult {
    const UNREADABLE: &str = "Could not read the project's current branch for the new worktree. No thread was created. Retry, or pass workspaceStrategy.";
    tokio::task::spawn_blocking(move || {
        let git = |arguments: &[&str]| {
            tern_server_vcs::git::Call::new("mcp.defaultWorktreeStrategy", &root, arguments)
                .timeout(std::time::Duration::from_secs(5))
                .run()
                .map_err(|_| UNREADABLE.to_owned())
        };
        let commit = git(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        if commit.exit_code == 1
            || commit.stderr.lines().any(|line| {
                line.starts_with("fatal: not a git repository")
                    || line.starts_with("fatal: gitfile does not point to a valid repository")
            })
        {
            return Ok(json!({"type": "root"}));
        }
        if commit.exit_code != 0 {
            return Err(UNREADABLE.to_owned());
        }
        let head = git(&["symbolic-ref", "--quiet", "--short", "HEAD"])?;
        if head.exit_code == 1 {
            Ok(json!({"type": "root"}))
        } else if head.exit_code == 0 && !head.stdout.trim().is_empty() {
            Ok(json!({"type": "worktree", "baseRef": head.stdout.trim()}))
        } else {
            Err(UNREADABLE.to_owned())
        }
    })
    .await
    .map_err(|_| UNREADABLE.to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_requested_and_held_options_in_the_same_format() {
        let current = json!({
            "instanceId": "acp",
            "model": "local",
            "options": { " session-profile ": " standard " },
        });
        let held = model_selection(Some(&current)).unwrap();
        let provider = json!({"models": [{
            "slug": "local",
            "capabilities": {"optionDescriptors": [{
                "id": "session-profile", "role": "mode", "type": "select",
                "options": [{"id": "standard"}],
            }]},
        }]});
        assert_eq!(
            held["options"],
            json!([{"id": "session-profile", "value": "standard"}])
        );
        assert!(check_model(&held, Some(&provider), Some(&held), "approval-required").is_ok());
        assert!(check_model(&held, Some(&provider), None, "approval-required").is_err());
        assert!(check_model(&held, Some(&provider), None, "full-access").is_ok());
    }
}
