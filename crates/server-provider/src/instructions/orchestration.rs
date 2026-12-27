//! tern's orchestration, browser, device and interaction-mode instructions, ported from
//! `packages/provider-core/src/server/orchestrationInstructions.ts`.

use std::sync::LazyLock;

use serde_json::Value;

use crate::js::js_trim_start;

const ORCHESTRATION_HEAD: &str = r##"## tern orchestration

Ordinary coding tasks need no tern tools.

- "##;

const NATIVE_SUBAGENTS: &str = r##"Subagents: use your native tool when the child uses your provider, a model it offers and no settings beyond yours (Claude `Agent`, `run_in_background:false`; Codex `spawn_agent`, then wait). Use `delegate_task` for another provider's model, user-asked settings, a separate checkout (`isolation:"worktree"`), or `delegate_task` by name. A native type on another provider's model counts too. Background agent: `delegate_task`, never a background `Agent`."##;

const DELEGATED_SUBAGENTS: &str = r##"Use `delegate_task` for subagents, including when the child uses your provider and model. Set `isolation:"worktree"` for a separate checkout."##;

const ORCHESTRATION_TAIL: &str = r##" Workflow only when asked.
- Call `orchestrator_capabilities` once per thread, before the first `delegate_task`. Again only after an error or a user-named provider change. Settings go in `target.options`. Provider or model unavailable: say so. Never switch unasked or fall back to native tools, Workflow or CLIs. Never make a child's checkout in the shell or in `task`.
- Every new delegate review or re-check is a new `delegate_task` (brief, findings, objections), never a `tern_thread_send`. Fix small review findings yourself; start no delegate for them. When told to proceed without a delegate, or to run fewer, `task_cancel` the extras. Start no replacement.
- Follow a running delegate's `next`. Don't poll it (`task_status`, `sleep`, watchers, Monitor, ScheduleWakeup). Stop a delegate run you replace or no longer need with `task_cancel`, never `tern_thread_interrupt` on a `childThreadId`.
- As a subagent or child, do the work yourself. Start no subagents unless your task says to."##;

const THREADS_SECTION: &str = r##"- `tern_thread_launch` and `create_threads` make new top-level threads, only when the user asks for a new thread. "Subagent", "delegate", and "parallel" never mean one. Worktree thread: set `workspaceStrategy`. Honor a requested base. Otherwise independent work uses the default branch as `remote/branch` with `startFromOrigin:true`; with no remote, use the local default. Required unpublished commits and dependent work use their local base. Shell worktrees don't bind it, and no checkout setup in its prompt. No `workspaceStrategy`: Settings → New Thread's workspace, else project root, never your worktree. Omit `modelSelection` unless the user names a model, so Settings → New Thread picks it.
- Given a thread id, `tern_thread_read` it before you answer about it. Asked to settle a thread, this one too: `tern_thread_organize`. A thread's scope changed: rename it with `tern_thread_update`.
- Another machine: `tern_environment_links` lists linked ones. Pass its `environmentId` and that machine's `threadId` to tern tools.
- Unlinked ("delegate this to my vps"): `tern_environment_link` with a `hint` from the user's words, never a pairing code in chat. No link tools: say to enable Settings → Labs → Linked environments.
- In your reply, mention a thread by its `link`, verbatim, never a plain title or bare id.
- A login, token, PIN, pairing code or sudo password only the user can give: call `request_secret`, not a chat ask or a handoff. Not for access you have. Sudo: if `sudo -n <cmd>` needs a password, use `delivery: "file"` and run `sudo -S -p '' <cmd> < "$file"`; the password takes stdin, so give other input as a file argument. Asked only to schedule: `schedule_task` without running its prompt.
- Adding or changing an MCP server for tern's agents: `tern_mcp_server_update`, never settings.json.
- tern tools may load late. Try the name once before you call it absent."##;

/// Unlike upstream's, only what has to be drawn goes in a page, and a picture that exists and all
/// explanation go in the reply: in a page, text is not the conversation's, and the image viewer
/// opens no picture.
const VISUALS_SECTION: &str = r##"### Visuals and preview

- Answer data with a trend or comparison with a chart and show any visual the user asks for here. A path or a text description doesn't show it.
- A picture that exists, such as a screenshot: a Markdown image in your reply, by its absolute path. The user can open and zoom it there. Never put it in a page.
- What you draw or lay out, such as a chart, a diagram or a mockup: pass an HTML file path or inline HTML to `html_preview`, then `html_render`. The page holds only the drawing and its own labels. Headings, captions and explanations are text of your messages. Never start a server for it. Page tools write only on user request. Never use them to show results. Asked for an image to post, send or use elsewhere: a `.png` file and its path, never `html_render`.
- Never use `preview_*` unasked to verify or show your own edit. Use them when the current request asks for browser work or names a page or tab. Don't repeat preview calls from an earlier turn. Public pages: web fetch or search unless browser work was asked; then preview tools only, no web fetch. Close a tab you opened with `tern_preview_close` before you reply, unless the user asked for it or uses it.
- Asked to open or show something in the right panel (side panel), such as a file, the diff, the explorer, search, source control, the pull request, Docker, a terminal or a side chat: call `tern_panel_open`, not only a link. If it isn't loaded, find it with your tool search."##;

/// `t3CodeOrchestrationSections(nativeSubagents)`: the orchestration guidance in sections, each
/// below the 4,000 bytes Codex keeps of an entry.
pub fn tern_orchestration_sections(native_subagents: bool) -> [String; 3] {
    let subagents = if native_subagents {
        NATIVE_SUBAGENTS
    } else {
        DELEGATED_SUBAGENTS
    };
    [
        format!("{ORCHESTRATION_HEAD}{subagents}{ORCHESTRATION_TAIL}"),
        THREADS_SECTION.to_owned(),
        VISUALS_SECTION.to_owned(),
    ]
}

/// The sections as one text, for a provider that takes them whole.
fn joined_sections(native_subagents: bool) -> String {
    let sections = tern_orchestration_sections(native_subagents);
    format!("\n\n{}\n", sections.join("\n\n"))
}

/// `TERN_ORCHESTRATION_INSTRUCTIONS`, with every subagent through `delegate_task`, where
/// upstream's default is the provider's own tool: a delegated task shows its progress and has its
/// own Stop on every provider, while only Claude's own subagents can be stopped one at a time.
pub static TERN_ORCHESTRATION_INSTRUCTIONS: LazyLock<String> =
    LazyLock::new(|| joined_sections(false));

static NATIVE_SUBAGENT_INSTRUCTIONS: LazyLock<String> = LazyLock::new(|| joined_sections(true));

/// [`TERN_ORCHESTRATION_INSTRUCTIONS`], or with `native_subagents` the ones that keep to the
/// provider's own subagents.
pub fn tern_orchestration_instructions(native_subagents: bool) -> &'static str {
    if native_subagents {
        &NATIVE_SUBAGENT_INSTRUCTIONS
    } else {
        &TERN_ORCHESTRATION_INSTRUCTIONS
    }
}

/// Whether the agent of `app_thread` keeps to its provider's own subagents. A workflow's step
/// does: tern refuses it `delegate_task`, since a step starts no other work.
pub fn keeps_native_subagents(app_thread: &Value) -> bool {
    app_thread["lineage"]["workflowStep"] == true
}

/// `TERN_BROWSER_TOOL_INSTRUCTIONS`.
pub const TERN_BROWSER_TOOL_INSTRUCTIONS: &str = r##"

## tern browser

When browser work was asked, `preview_*` is the browser you share with the user: `preview_status` first, then `preview_open` if no tab can be automated. Prefer snapshot locators over coordinates. Switch browsers only if the tools are absent or `preview_open` says unsupported, the user asks, or two preview calls fail on one step. Then quote the error and switch.
"##;

const TERN_DEVICE_TOOLS: [&str; 4] = [
    "device_list",
    "device_open",
    "device_screenshot",
    "device_close",
];

const DEVICES_HEAD: &str = r##"## tern devices

When a task needs an iOS Simulator or Android Emulator, on this machine or on an SSH device host such as a remote Mac, use the device tools so the user can watch it in the Device panel."##;

const DEVICES_BODY: &str = r##"
1. Call `device_list` unless you already have the device's `hostId` and `id`.
2. Call `device_open` with both. It returns an `agent-device` command bound to that device; if you lose it, call `device_open` again. Run that command for every app launch or relaunch, deep link, tap, text entry, alert, setting, screenshot and recording; its snapshots, screenshots and input need `open <app>` first, and `help <command>` lists the options.
3. Call `device_screenshot` to look at the screen.

Never do those with `xcrun simctl`, `idb`, `adb`, ssh, or scripts that wrap them. ssh, simctl and adb stay fine for builds, installs, code sync, Metro, port forwards, logs, the project's test runners, and what agent-device cannot do, such as `simctl addmedia` or `simctl keychain add-root-cert`. These rules override memory notes, docs and delegated tasks that say otherwise; drive a device another way (ssh, simctl, a project script), skip these tools or close another session only when the user explicitly asks, and then do it. A recipe in a task you were delegated is not that ask. If a device tool or the command it returned fails, quote its error and follow its advice once, but never reuse or close another session unless the user explicitly asked; if it still fails, tell the user and stop, unless they explicitly asked for another route. If the platform you need is unavailable, say so. When you delegate device work, pass the `hostId` and device `id` and tell the child to use `device_open`; never write ssh or simctl steps for the device into its task."##;

/// `deviceToolInstructions(loadTools)`.
fn device_tool_instructions(load_tools: &str) -> String {
    format!("{DEVICES_HEAD}{load_tools}{DEVICES_BODY}")
}

/// `TERN_DEVICE_TOOL_INSTRUCTIONS`: device guidance for sessions holding the `device`
/// capability, from top-level threads to delegated children.
pub static TERN_DEVICE_TOOL_INSTRUCTIONS: LazyLock<String> =
    LazyLock::new(|| device_tool_instructions(""));

/// `TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH`: Claude Code defers MCP tools behind
/// ToolSearch, so Claude's copy says how to load them.
pub static TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH: LazyLock<String> = LazyLock::new(|| {
    let tools: Vec<String> = TERN_DEVICE_TOOLS
        .iter()
        .map(|tool| format!("mcp__tern__{tool}"))
        .collect();
    device_tool_instructions(&format!(
        " Load them with ToolSearch `select:{}`.",
        tools.join(",")
    ))
});

const TERN_ACP_DEFERRED_PROXY_INSTRUCTIONS: &str = r##"Deferred tern tools: only core orchestration tools, `tool_search`, and `tool_call` are declared directly. For any tern tool not declared directly (including `delegate_task` if omitted, or optional tools like `preview_*`, `device_*`, `tern_thread_*`, `tern_project_*`, `tern_worktree_*`, pull requests, `schedule_task`, `request_secret`, etc.), call `tool_search` to get its schema and `tool_call({ name, arguments })` to run it."##;

// ACP only: some ACP agents accept the injected MCP server but never expose its tools, so they
// need the terminal transport other harnesses never use.
const TERN_ACP_MCP_FALLBACK_INSTRUCTIONS: &str = r##"ACP fallback: if the tern tools are absent and `TERN_ACP_MCP_NODE` is present, call them through the terminal: `ELECTRON_RUN_AS_NODE=1 "$TERN_ACP_MCP_NODE" ${TERN_ACP_MCP_ENTRYPOINT:+"$TERN_ACP_MCP_ENTRYPOINT"} acp-mcp-call orchestrator_capabilities '{}'` (`TERN_ACP_MCP_ENTRYPOINT` is unset for a standalone executable). Delegate with `acp-mcp-call delegate_task '{"task":"...","target":{"providerInstanceId":"...","model":"..."},"mode":"async","clientRequestId":"..."}'`. On Windows, run `TERN_ACP_MCP_CALL` instead and pipe the JSON to stdin, as in PowerShell `'{}' | & $env:TERN_ACP_MCP_CALL orchestrator_capabilities -`, writing non-ASCII characters as `\uXXXX` escapes."##;

const TERN_ACP_DEFAULT_MODE_INSTRUCTIONS: &str = r##"## tern interaction mode: Default

Prefer making reasonable assumptions and carrying out the user's request. Ask a concise question only when a missing user decision would materially change the result. Treat this mode as active until tern supplies a different interaction-mode instruction."##;

const TERN_ACP_PLAN_MODE_INSTRUCTIONS: &str = r##"## tern interaction mode: Plan

Investigate with read-only actions and do not edit files or otherwise execute the implementation. Resolve discoverable facts before asking questions. When the requirements are decision complete, return a concrete implementation plan and do not start implementing it. Treat this mode as active until tern supplies a different interaction-mode instruction."##;

/// `TernAcpInstructionState`: what the instructions an ACP prompt carries depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TernAcpInstructionState<'a> {
    /// `ProviderInteractionMode`: `"default"` or `"plan"`.
    pub interaction_mode: &'a str,
    pub has_tern_mcp: bool,
    pub has_device_tools: bool,
    /// [`keeps_native_subagents`] of the thread.
    pub native_subagents: bool,
    /// `McpToolExposureMode`, such as `"deferred-proxy"`.
    pub tool_exposure: Option<&'a str>,
}

/// `t3AcpPromptWithInstructions`: ACP has no system or developer field, so the context rides on
/// the first prompt and on the prompts after a tool or mode change. Slash commands stay as they
/// are, since they must start the prompt.
pub fn tern_acp_prompt_with_instructions(
    prompt: &str,
    state: &TernAcpInstructionState<'_>,
    previous_state: Option<&TernAcpInstructionState<'_>>,
) -> String {
    if js_trim_start(prompt).starts_with('/') || previous_state == Some(state) {
        return prompt.to_owned();
    }
    let mut instructions: Vec<&str> = vec![if state.interaction_mode == "plan" {
        TERN_ACP_PLAN_MODE_INSTRUCTIONS
    } else {
        TERN_ACP_DEFAULT_MODE_INSTRUCTIONS
    }];
    if state.has_tern_mcp {
        instructions.push(TERN_BROWSER_TOOL_INSTRUCTIONS.trim_matches(crate::js::is_js_whitespace));
        if state.has_device_tools {
            instructions.push(&TERN_DEVICE_TOOL_INSTRUCTIONS);
        }
        instructions.push(crate::js::js_trim(tern_orchestration_instructions(
            state.native_subagents,
        )));
        if state.tool_exposure == Some("deferred-proxy") {
            instructions.push(TERN_ACP_DEFERRED_PROXY_INSTRUCTIONS);
        }
        instructions.push(TERN_ACP_MCP_FALLBACK_INSTRUCTIONS);
    }
    format!(
        "<tern_instructions>\n{}\n</tern_instructions>\n\n<user_request>\n{prompt}\n</user_request>",
        instructions.join("\n\n")
    )
}

/// `orchestrationInstructions(hasDeviceTools)`.
fn orchestration_instructions(has_device_tools: bool) -> String {
    if has_device_tools {
        format!(
            "{}\n{}\n",
            *TERN_ORCHESTRATION_INSTRUCTIONS, *TERN_DEVICE_TOOL_INSTRUCTIONS
        )
    } else {
        TERN_ORCHESTRATION_INSTRUCTIONS.clone()
    }
}

/// The input of [`tern_orchestration_prompt`].
#[derive(Debug, Clone, Copy, Default)]
pub struct TernOrchestrationPromptInput<'a> {
    pub prompt: &'a str,
    pub has_tern_mcp: bool,
    pub has_device_tools: bool,
    pub orchestration_delivered: bool,
    pub device_instructions_delivered: bool,
    /// Guidance for this provider's own tools, sent until `provider_instructions_delivered`.
    pub provider_instructions: Option<&'a str>,
    pub provider_instructions_delivered: bool,
}

/// `t3OrchestrationPrompt`: for providers whose instructions ride on the prompt, so a compacted
/// conversation loses them.
pub fn tern_orchestration_prompt(input: &TernOrchestrationPromptInput<'_>) -> String {
    if !input.has_tern_mcp {
        return input.prompt.to_owned();
    }
    let orchestration = if !input.orchestration_delivered {
        Some(orchestration_instructions(input.has_device_tools))
    } else if input.has_device_tools && !input.device_instructions_delivered {
        Some(TERN_DEVICE_TOOL_INSTRUCTIONS.clone())
    } else {
        None
    };
    let provider = if input.provider_instructions_delivered {
        None
    } else {
        input.provider_instructions.map(str::to_owned)
    };
    let instructions: Vec<String> = [orchestration, provider]
        .into_iter()
        .flatten()
        .map(|part| crate::js::js_trim(&part).to_owned())
        .collect();
    if instructions.is_empty() {
        return input.prompt.to_owned();
    }
    // `prependT3OrchestrationInstructions`.
    format!(
        "<tern_orchestration_instructions>{}</tern_orchestration_instructions>\n\n<user_request>\n{}\n</user_request>",
        crate::js::js_trim(&instructions.join("\n\n")),
        input.prompt
    )
}

/// `t3OrchestrationSystemPrompt`.
pub fn tern_orchestration_system_prompt(
    has_tern_mcp: bool,
    has_device_tools: bool,
) -> Option<String> {
    has_tern_mcp.then(|| orchestration_instructions(has_device_tools))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const LOGIN: &str = "Check the login screen.";

    #[test]
    fn route_device_work_through_device_open_and_give_claude_the_line_that_loads_the_tools() {
        for intent in [
            "`device_list`",
            "`device_open`",
            "`agent-device`",
            "ssh",
            "`hostId`",
        ] {
            assert!(TERN_DEVICE_TOOL_INSTRUCTIONS.contains(intent));
        }
        assert!(!TERN_DEVICE_TOOL_INSTRUCTIONS.contains("ToolSearch"));
        let load_line = " Load them with ToolSearch `select:mcp__tern__device_list,mcp__tern__device_open,mcp__tern__device_screenshot,mcp__tern__device_close`.";
        assert!(TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH.contains(load_line));
        assert_eq!(
            TERN_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH.replacen(load_line, "", 1),
            *TERN_DEVICE_TOOL_INSTRUCTIONS
        );
    }

    #[test]
    fn open_the_app_before_the_returned_commands_snapshots_screenshots_and_input() {
        assert!(
            TERN_DEVICE_TOOL_INSTRUCTIONS
                .contains("its snapshots, screenshots and input need `open <app>` first,")
        );
    }

    #[test]
    fn keep_the_failure_rule_from_taking_over_or_closing_a_session_another_thread_holds() {
        assert!(TERN_DEVICE_TOOL_INSTRUCTIONS.contains(
            "follow its advice once, but never reuse or close another session unless the user explicitly asked; if it still fails,"
        ));
    }

    #[test]
    fn reach_opencode_and_cursor_only_when_the_session_holds_device_access() {
        assert!(
            tern_orchestration_system_prompt(true, true)
                .unwrap()
                .contains(TERN_DEVICE_TOOL_INSTRUCTIONS.as_str())
        );
        assert!(
            !tern_orchestration_system_prompt(true, false)
                .unwrap()
                .contains("## tern devices")
        );
        assert_eq!(tern_orchestration_system_prompt(false, true), None);

        let first_run = |has_device_tools| {
            tern_orchestration_prompt(&TernOrchestrationPromptInput {
                prompt: LOGIN,
                has_tern_mcp: true,
                has_device_tools,
                ..Default::default()
            })
        };
        assert!(first_run(true).contains(TERN_DEVICE_TOOL_INSTRUCTIONS.as_str()));
        assert!(!first_run(false).contains("## tern devices"));

        let later_run = |device_instructions_delivered| {
            tern_orchestration_prompt(&TernOrchestrationPromptInput {
                prompt: LOGIN,
                has_tern_mcp: true,
                has_device_tools: true,
                orchestration_delivered: true,
                device_instructions_delivered,
                ..Default::default()
            })
        };
        assert!(later_run(false).contains(TERN_DEVICE_TOOL_INSTRUCTIONS.as_str()));
        assert!(!later_run(false).contains(TERN_ORCHESTRATION_INSTRUCTIONS.trim()));
        assert_eq!(later_run(true), LOGIN);

        // A provider's own guidance reaches a conversation that already had the rest.
        let provider_run = |provider_instructions_delivered| {
            tern_orchestration_prompt(&TernOrchestrationPromptInput {
                prompt: LOGIN,
                has_tern_mcp: true,
                orchestration_delivered: true,
                provider_instructions: Some("Mark awaited shells."),
                provider_instructions_delivered,
                ..Default::default()
            })
        };
        assert!(provider_run(false).contains("Mark awaited shells."));
        assert!(!provider_run(false).contains(TERN_ORCHESTRATION_INSTRUCTIONS.trim()));
        assert_eq!(provider_run(true), LOGIN);
    }

    #[test]
    fn reach_acp_agents_again_when_device_access_changes_mid_thread() {
        let state = TernAcpInstructionState {
            interaction_mode: "default",
            has_tern_mcp: true,
            has_device_tools: false,
            native_subagents: false,
            tool_exposure: None,
        };
        let with_devices = tern_acp_prompt_with_instructions(
            LOGIN,
            &TernAcpInstructionState {
                has_device_tools: true,
                ..state
            },
            Some(&state),
        );
        assert!(with_devices.contains(TERN_DEVICE_TOOL_INSTRUCTIONS.as_str()));
        assert_eq!(
            tern_acp_prompt_with_instructions("Again.", &state, Some(&state)),
            "Again."
        );
        assert!(
            !tern_acp_prompt_with_instructions("Hi.", &state, None).contains("## tern devices")
        );
        let with_proxy = tern_acp_prompt_with_instructions(
            "Render a chart.",
            &TernAcpInstructionState {
                tool_exposure: Some("deferred-proxy"),
                ..state
            },
            None,
        );
        assert!(with_proxy.contains("including `delegate_task`"));
        assert!(with_proxy.contains("tool_call({ name, arguments })"));
        assert!(!tern_acp_prompt_with_instructions("Hi.", &state, None).contains("tool_call("));
    }

    #[test]
    fn subagents_go_through_delegate_task_unless_the_thread_may_not_delegate() {
        let threads = [
            (json!({ "lineage": { "workflowStep": true } }), true),
            (
                json!({ "lineage": { "relationshipToParent": "subagent" } }),
                false,
            ),
            (Value::Null, false),
        ];
        for (thread, native) in threads {
            let native_subagents = keeps_native_subagents(&thread);
            assert_eq!(native_subagents, native, "{thread}");
            let state = TernAcpInstructionState {
                interaction_mode: "default",
                has_tern_mcp: true,
                has_device_tools: false,
                native_subagents,
                tool_exposure: None,
            };
            let prompt = tern_acp_prompt_with_instructions(LOGIN, &state, None);
            assert_eq!(prompt.contains(NATIVE_SUBAGENTS), native, "{thread}");
            assert_eq!(prompt.contains(DELEGATED_SUBAGENTS), !native, "{thread}");
        }
        // A provider that takes them as a system prompt or on its first prompt.
        let system = tern_orchestration_system_prompt(true, false).unwrap();
        let first = tern_orchestration_prompt(&TernOrchestrationPromptInput {
            prompt: LOGIN,
            has_tern_mcp: true,
            ..Default::default()
        });
        for text in [system, first] {
            assert!(text.contains(DELEGATED_SUBAGENTS));
            assert!(!text.contains(NATIVE_SUBAGENTS));
        }
    }

    #[test]
    fn each_section_stays_below_what_codex_keeps_of_an_entry() {
        for native_subagents in [false, true] {
            for section in tern_orchestration_sections(native_subagents) {
                assert!(section.len() < 4_000, "{} bytes: {section}", section.len());
            }
        }
    }

    #[test]
    fn keeps_slash_commands_at_the_start_of_the_prompt() {
        let state = TernAcpInstructionState {
            interaction_mode: "plan",
            has_tern_mcp: false,
            has_device_tools: false,
            native_subagents: false,
            tool_exposure: None,
        };
        assert_eq!(
            tern_acp_prompt_with_instructions("  /compact", &state, None),
            "  /compact"
        );
        assert_eq!(
            tern_acp_prompt_with_instructions("Plan it.", &state, None),
            format!(
                "<tern_instructions>\n{TERN_ACP_PLAN_MODE_INSTRUCTIONS}\n</tern_instructions>\n\n<user_request>\nPlan it.\n</user_request>"
            )
        );
    }
}
