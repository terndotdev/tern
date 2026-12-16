//! Scoped GitHub issues and thread issue links on the agent MCP endpoint.
use serde_json::{Map, Value, json};

use super::{AgentTools, Caller, ToolResult, delegation::failure, text};
use tern_server_threads::threads::{
    issues::{IssueCaller, IssueChange, IssueWriteAccess},
    metadata::mode_code,
};
use tern_server_vcs::source_control::{IssueMutation, IssueState};
use tern_server_wire::Answer;

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(
        name,
        "list_issues"
            | "read_issue"
            | "create_issue"
            | "comment_on_issue"
            | "set_issue_state"
            | "list_thread_issues"
            | "link_issue"
            | "unlink_issue"
    )
}

pub(crate) fn normalize(mut input: Map<String, Value>) -> Value {
    for field in [
        "projectId",
        "query",
        "key",
        "url",
        "threadId",
        "scope",
        "title",
    ] {
        if let Some(value) = input.get_mut(field)
            && let Some(text) = value.as_str()
        {
            *value = json!(tern_server_wire::schema::js_trim(text));
        }
    }
    for field in ["labels", "assignees"] {
        if let Some(items) = input.get_mut(field).and_then(Value::as_array_mut) {
            for item in items {
                if let Some(value) = item.as_str() {
                    *item = json!(tern_server_wire::schema::js_trim(value));
                }
            }
        }
    }
    Value::Object(input)
}

impl AgentTools<'_> {
    pub(crate) async fn issue_tool(&self, name: &str, input: &Value) -> ToolResult {
        match name {
            "create_issue" | "comment_on_issue" | "set_issue_state" => {
                return self.mutate_issue(name, input).await;
            }
            "list_thread_issues" => return self.list_thread_issues(input).await,
            "link_issue" | "unlink_issue" => return self.change_issue_link(name, input).await,
            _ => {}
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
        let mut result = issue_detail(&detail);
        let project = text(&detail, "projectId");
        if let Ok(access) = self.issue_write_access().await
            && self
                .threads
                .authorize_issue_write(&access, project, None)
                .await
                .is_ok()
        {
            result["writable"] = json!(true);
            result["states"] = IssueState::options();
            for capability in ["create", "comment"] {
                result["capabilities"][capability] = json!(true);
            }
        }
        Ok(result)
    }

    async fn writing_issue_caller(&self) -> ToolResult {
        self.caller_shell(true).await.map_err(|message| {
            failure(
                match &self.caller {
                    Caller::Client { .. } => "capability_denied",
                    Caller::Thread(_) => "parent_not_active",
                },
                message,
            )
        })
    }

    fn issue_caller(&self) -> IssueCaller {
        match &self.caller {
            Caller::Thread(caller) => IssueCaller::Thread(caller.clone()),
            Caller::Client { namespace, .. } => IssueCaller::Client {
                session_id: namespace
                    .strip_prefix("client:")
                    .unwrap_or_default()
                    .to_owned(),
            },
        }
    }

    async fn issue_write_access(&self) -> Result<IssueWriteAccess, String> {
        let caller = self.writing_issue_caller().await?;
        Ok(IssueWriteAccess {
            caller: self.issue_caller(),
            limit: self.caller.limit(&caller),
            thread_project_id: caller["projectId"].as_str().map(str::to_owned),
        })
    }

    async fn mutate_issue(&self, name: &str, input: &Value) -> ToolResult {
        let access = &self.issue_write_access().await?;
        let project = input["projectId"]
            .as_str()
            .or(access.thread_project_id.as_deref())
            .ok_or_else(project_required)?;
        let operation = mutation(name, input)?;
        let authorize = |root| async move {
            self.threads
                .authorize_issue_write(access, project, root)
                .await
                .map_err(|error| failure(error.code, error.message))
        };
        authorize(None).await?;
        let resolve = || {
            self.source_control
                .resolve_issue_write(self.threads.db(), project, input, &operation)
        };
        let target = resolve().await.map_err(issue_failure)?;
        authorize(Some(target.workspace_root())).await?;
        let writer = self
            .source_control
            .issue_writer(&target, &operation)
            .await
            .map_err(issue_failure)?;
        let recheck = || async {
            if !target.same_binding(&resolve().await.map_err(issue_failure)?) {
                return Err(error(
                    "IssueOperationError",
                    "The project's GitHub repository changed before the issue write.",
                ));
            }
            authorize(Some(target.workspace_root())).await
        };
        recheck().await?;
        let prepared = writer.prepare().await.map_err(issue_failure)?;
        recheck().await?;
        prepared
            .send(input["url"].as_str())
            .await
            .map_err(issue_failure)
    }

    async fn change_issue_link(&self, name: &str, input: &Value) -> ToolResult {
        let caller = self.writing_issue_caller().await?;
        let target = input["threadId"].as_str();
        if let Some(own) = self.caller.thread_id()
            && target.is_some_and(|target| target != own)
        {
            return Err(error(
                "IssueThreadNotFoundError",
                "A thread credential can only change its own issue links.",
            ));
        }
        let thread_id = target.or_else(|| self.caller.thread_id()).ok_or_else(|| {
            error(
                "IssueThreadRequiredError",
                "Pass threadId when outside a thread.",
            )
        })?;
        let thread = if self.caller.thread_id().is_some() {
            caller.clone()
        } else {
            self.target(input)
                .await
                .map_err(|message| error("IssueThreadNotFoundError", &message))?
        };
        let limit = self.caller.limit(&caller);
        if let Some(mode) = limit.exceeded(
            text(&thread, "runtimeMode"),
            text(&thread, "interactionMode"),
        ) {
            return Err(failure(
                mode_code(mode),
                "The target thread's mode exceeds this MCP caller's limit.",
            ));
        }
        let thread_project_id = text(&thread, "projectId");
        let project = input["projectId"].as_str().unwrap_or(thread_project_id);
        if project.is_empty() {
            return Err(project_required());
        }
        if input.get("key").is_none() && input.get("url").is_none() {
            return Err(error(
                "IssueTargetIncompleteError",
                "Pass either url or key.",
            ));
        }

        let owner = self.issue_caller();
        let db = self.threads.db();
        let lookup = || {
            self.source_control
                .resolve_project_issue(db, project, input)
        };
        let issue = lookup().await.map_err(issue_failure)?;
        let metadata = if name == "link_issue" {
            let metadata = self
                .source_control
                .issue_link_metadata(&issue)
                .await
                .map_err(issue_failure)?;
            // The remote may have changed while GitHub was answering.
            if !issue.same_binding(&lookup().await.map_err(issue_failure)?) {
                return Err(error(
                    "IssueLinkFailedError",
                    "The project's repository changed while resolving the issue.",
                ));
            }
            Some(metadata)
        } else {
            None
        };
        let request = IssueChange {
            thread_id: thread_id.to_owned(),
            thread_project_id: thread_project_id.to_owned(),
            issue,
            requested_url: input["url"].as_str().map(str::to_owned),
            metadata,
        };
        self.threads
            .change_issue(owner, limit, request)
            .await
            .map_err(|error| {
                if error.code == "orchestration_error" {
                    self::error("IssueLinkFailedError", &error.message)
                } else {
                    failure(error.code, error.message)
                }
            })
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

fn mutation(name: &str, input: &Value) -> Result<IssueMutation, String> {
    if name == "create_issue" {
        return Ok(IssueMutation::Create(json!({
            "title": input["title"],
            "body": input["body"].as_str().unwrap_or_default(),
            "labels": input["labels"].as_array().map_or(&[][..], Vec::as_slice),
            "assignees": input["assignees"].as_array().map_or(&[][..], Vec::as_slice),
        })));
    }
    if input.get("url").is_none() && input.get("key").is_none() {
        return Err(error(
            "IssueTargetIncompleteError",
            "Pass either url or key.",
        ));
    }
    if name == "set_issue_state" {
        return IssueState::named(tern_server_wire::schema::js_trim(text(input, "state")))
            .map(IssueMutation::SetState)
            .ok_or_else(|| {
                error(
                    "IssueOperationError",
                    "Pass Open, Completed, or Not planned as state.",
                )
            });
    }
    if input["audience"] == "internal" {
        return Err(error(
            "IssueOperationError",
            "GitHub issue comments have no private audience.",
        ));
    }
    Ok(IssueMutation::Comment(text(input, "body").to_owned()))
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

fn issue_failure(answer: Answer) -> String {
    match issue_answer(Some(answer)) {
        Err(error) => error,
        Ok(_) => error("IssueLinkFailedError", "Unable to resolve the issue."),
    }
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
    #[expect(
        clippy::expect_used,
        reason = "issue_entry builds a Value::Object in fields and only inserts keys"
    )]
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
