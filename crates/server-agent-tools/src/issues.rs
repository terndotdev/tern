//! Scoped GitHub reads and thread issue links on the agent MCP endpoint.
use serde_json::{Map, Value, json};

use super::{AgentTools, ToolResult};
use tern_server_wire::Answer;

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(name, "list_issues" | "read_issue" | "list_thread_issues")
}

pub(crate) fn normalize(mut input: Map<String, Value>) -> Value {
    for field in ["projectId", "query", "key", "url", "threadId"] {
        if let Some(value) = input.get_mut(field)
            && let Some(text) = value.as_str()
        {
            *value = json!(text.trim());
        }
    }
    Value::Object(input)
}

impl AgentTools<'_> {
    pub(crate) async fn issue_tool(&self, name: &str, input: &Value) -> ToolResult {
        if name == "list_thread_issues" {
            return self.list_thread_issues(input).await;
        }

        let project = input["projectId"].as_str();
        let caller = if project.is_none() && self.caller.thread_id().is_some() {
            self.caller_shell(false).await?
        } else {
            Value::Null
        };
        let preferred = caller["projectId"].as_str();
        let db = self.threads.db();
        if name == "list_issues" {
            let project = project.or(preferred).ok_or_else(project_required)?;
            let mut request = input.clone();
            request["projectId"] = json!(project);
            if request.get("state").is_none() {
                request["state"] = json!("open");
            }
            let listed = issue_answer(
                self.source_control
                    .list_project_issues(db.clone(), request)
                    .await,
            )?;
            return Ok(json!({
                "issues": rows(&listed["entries"], issue_entry),
                "nextCursors": listed["nextCursors"],
                "errors": rows(&listed["errors"], |row| fields(row, &["projectId", "message"])),
            }));
        }

        if input.get("url").is_none() {
            if input.get("key").is_none() {
                return Err(error(
                    "IssueTargetIncompleteError",
                    "Pass either url or key.",
                ));
            }
            if project.or(preferred).is_none() {
                return Err(project_required());
            }
        }
        let detail = issue_answer(
            self.source_control
                .read_project_issue(db, project, preferred, input)
                .await,
        )?;
        Ok(issue_detail(&detail))
    }

    async fn list_thread_issues(&self, input: &Value) -> ToolResult {
        let target = input["threadId"].as_str();
        if let Some(caller) = self.caller.thread_id()
            && target.is_some_and(|target| target != caller)
        {
            return Err(error(
                "IssueThreadNotFoundError",
                "A thread credential can only read its own issue links.",
            ));
        }
        if target.or_else(|| self.caller.thread_id()).is_none() {
            return Err(error(
                "IssueThreadRequiredError",
                "Pass threadId when outside a thread.",
            ));
        }
        let thread = self.target(input).await?;
        Ok(json!({
            "issues": rows(&thread["issues"], |row| {
                fields(row, &[
                    "projectId", "tracker", "host", "scope", "key", "url", "source",
                    "displayKey", "title",
                ])
            }),
        }))
    }
}

fn project_required() -> String {
    error(
        "IssueProjectRequiredError",
        "Pass projectId when outside a thread.",
    )
}

fn error(tag: &str, message: &str) -> String {
    json!({"_tag": tag, "message": message}).to_string()
}

fn issue_answer(answer: Option<Answer>) -> ToolResult {
    match answer {
        Some(Answer::Exit(Ok(result))) => Ok(result),
        Some(Answer::Exit(Err(mut result))) => {
            if let Some(detail) = result.get("detail") {
                result["message"] = detail.clone();
            }
            Err(result.to_string())
        }
        Some(Answer::Defect(message)) => Err(error("IssueOperationError", &message)),
        None => Err(error(
            "IssueUnavailableError",
            "GitHub reads are unavailable.",
        )),
    }
}

fn rows(value: &Value, map: impl Fn(&Value) -> Value) -> Vec<Value> {
    value.as_array().into_iter().flatten().map(map).collect()
}

fn fields(row: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| ((*key).to_owned(), row[*key].clone()))
            .collect(),
    )
}

fn issue_entry(row: &Value) -> Value {
    let mut result = fields(
        row,
        &[
            "projectId",
            "tracker",
            "host",
            "scope",
            "key",
            "url",
            "displayKey",
            "title",
            "state",
            "updatedAt",
            "commentCount",
        ],
    );
    if result["state"]["closeReason"].is_null()
        && let Some(state) = result["state"].as_object_mut()
    {
        state.shift_remove("closeReason");
    }
    result["author"] = row["author"]["login"].clone();
    result["assignees"] = json!(rows(&row["assignees"], |actor| actor["login"].clone()));
    result["labels"] = json!(rows(&row["labels"], |label| label["name"].clone()));
    result
}

fn issue_detail(detail: &Value) -> Value {
    let mut result = issue_entry(detail);
    result
        .as_object_mut()
        .expect("issue object")
        .shift_remove("commentCount");
    for name in ["createdAt", "closedAt", "writable", "states", "body"] {
        result[name] = detail[name].clone();
    }
    result["capabilities"] = json!({
        "create": false, "edit": false, "comment": false, "labels": false, "assignees": false,
        "reactions": false, "templates": false, "linkedPullRequests": true, "events": false,
        "search": true,
    });
    result["comments"] = json!(rows(&detail["comments"], |row| {
        let mut comment = fields(row, &["id", "body", "createdAt"]);
        comment["author"] = row["author"]["login"].clone();
        comment
    }));
    result["commentsTruncated"] = json!(!detail["commentsCursor"].is_null());
    result["linkedPullRequests"] = json!(rows(&detail["linkedPullRequests"], |row| {
        let mut pull = fields(row, &["url", "title", "state"]);
        pull["closesIssue"] = json!(true);
        pull
    }));
    result
}
