//! MCP thread search and model settings over the native projections and commands.

use serde_json::{Value, json};
use tern_server_projection::search::threads;
use tern_server_threads::turns::intake::model_selection;
use tern_server_wire::schema::{js_trim, utf16_len};

use super::{
    AgentTools, ToolResult, answer, check_limit, command_id, project::check_model, text,
    workflow_step::is_step,
};

impl AgentTools<'_> {
    pub(crate) async fn search_threads(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(false).await?;
        let query = js_trim(text(input, "query"));
        if !(2..=200).contains(&utf16_len(query)) {
            return Err("Pass a search query between 2 and 200 characters.".to_owned());
        }
        let project = match input["projectId"].as_str().map(js_trim) {
            Some("") => return Err("Pass a nonempty projectId.".to_owned()),
            Some(project) => Some(project),
            None => caller["projectId"].as_str(),
        };
        let project = project.map(str::to_owned);
        let query = query.to_owned();
        let limit = input["limit"].as_u64().map(|limit| limit as usize);
        let step = is_step(&caller).then(|| text(&caller, "id").to_owned());
        let db = self.threads.db().clone();
        let mut matches = tokio::task::spawn_blocking(move || {
            threads::search(
                &db,
                &query,
                limit,
                project.as_deref(),
                step.as_deref(),
                jiff::Timestamp::now().as_millisecond() as f64,
            )
        })
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| "Unable to search threads.".to_owned())?;
        for row in &mut matches {
            row["link"] = json!(self.link(text(row, "threadId"), text(row, "title")));
        }
        Ok(json!({"currentThreadId": self.caller.thread_id(), "matches": matches}))
    }

    pub(crate) async fn configure_thread(&self, input: &Value) -> ToolResult {
        let requested = input.get("modelSelection");
        let caller = self.caller_shell(requested.is_some()).await?;
        let target = self.target(input).await?;
        let held = &target["modelSelection"];
        let Some(requested) = requested else {
            return Ok(json!({
                "threadId": target["id"], "modelSelection": held,
                "runtimeMode": target["runtimeMode"], "interactionMode": target["interactionMode"],
            }));
        };
        let limit = self.caller.limit(&caller);
        check_limit(&limit, &target)?;
        let model = model_selection(Some(requested))
            .map_err(|_| "Pass a model selection with instanceId and model.".to_owned())?;
        let provider = self
            .providers
            .as_array()
            .into_iter()
            .flatten()
            .find(|provider| provider["instanceId"] == model["instanceId"]);
        let normalized_held = model_selection(Some(held)).ok();
        check_model(
            &model,
            provider,
            normalized_held.as_ref(),
            &limit.runtime_mode,
        )?;
        answer(
            self.threads
                .configure_model(
                    text(&target, "id"),
                    command_id(),
                    model,
                    held.clone(),
                    limit,
                )
                .await,
        )
    }
}
