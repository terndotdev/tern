# Workflow definitions

A workflow definition is a JSON file that says which agents work on something, in which order, and what a person decides on the way. tern compiles it to the same plan its own workflows have ([Second opinion](server-orchestration.md#the-second-opinion-workflow) and the others), so one engine carries both out.

A definition is data. Its steps are an agent's turn, a question to a person, or one of tern's own operations. None is a shell command, a Node program or a script, and a field tern does not know is refused.

[`example.json`](../crates/server-scheduled/src/workflows/definitions/example.json), [`split.json`](../crates/server-scheduled/src/workflows/definitions/split.json), which has one agent split the work and one make each part, and [`publish.json`](../crates/server-scheduled/src/workflows/definitions/publish.json), which opens a pull request and waits for its checks, are whole ones, and tern's tests compile them. The code is `crates/server-scheduled/src/workflows/definitions/format.rs`.

## Drafts and approval

- **Where it is.** `userdata/workflows/<name>.json` in the server's base folder ([Where tern keeps its files](server.md#where-tern-keeps-its-files)). A definition is saved over the connection, or its file is written by hand.
- **A file is only ever a draft**, whoever wrote it. No run and no schedule starts from it.
- **A person approves one by its hash.** `workflows.readDefinition` shows the whole content, its steps with what each agent may do, and the hash. `workflows.approveDefinition` names that hash, and is refused as `stale` when the draft has another one by then. So what is approved is what was read. In tern that is done in the [library](ui.md#workflow-library) on the Workflows page.
- **Who may.** Saving, approving and removing need `orchestration:operate`, as starting a run does. For an agent (`Respondent::Agent`), the engine saves and changes drafts, and refuses to approve or remove anything. Agents ask through [tools of their own](server-orchestration.md#the-workflow-tools-on-mcp), and none of those approves or removes.
- **An approved version is kept whole in the database** (`workflow_store`, under `tern/definitions/`), with who approved it and when. Its number goes up with each approval, and a number is never used again, also after the definition was removed. A later draft leaves the versions before it in use.
- **The hash** is `sha256:` and the SHA-256 of the JSON with its keys sorted and no spaces between, so laying the file out again changes nothing, and changing one letter of a prompt does. A version whose content no longer has its hash is not started.

What this does not guard against is a program that can already write to the server's database, which an agent with full access to your account can. The approval keeps definitions, and what agents write through tern, from starting anything by themselves.

## Runs

A run keeps the definition it started with, and its hash, in tern's column `tern_definition_json` of `workflow_runs`. It is written in the transaction that starts the run and reads the approval. The run builds its plan from that alone, so it goes on as it started, also after a restart, when the definition was changed, approved again or removed meanwhile. When what the run keeps no longer has its hash, the run pauses and says so.

A start names the workflow as `custom/<name>` with an approved version, so a definition never stands in for one of tern's own workflows. The rest is as for those: the inputs are checked first, a schedule, GitHub and an agent start only what publishes nothing [unless the user lets them](#what-runs-without-a-person), an agent also nothing above its own thread's mode, and a person can give steps other agents.

A person can also pin a run, rename it, and delete it once it has ended, in the app only: the tools an agent has do none of that ([Pinned, renamed and deleted runs](server-orchestration.md#pinned-renamed-and-deleted-runs)). Deleting a run leaves its definition as it is.

## How many agents work at once

Across all runs, a server lets as many agent steps work at once as the user set in Settings → Workflows, from 1 to 20 (#1752). The others wait in line, each run in the order it asked. The server keeps the number as `workflowAgentLimit` in `userdata/settings.json`, 2 while nobody set it, and every client shows and changes the same one.

- **A change holds from the next place given out**, without a restart, also for the steps in line. Raised, they start up to the new number. Lowered, agents at work finish their step, and none starts until there is room.
- **Other limits stay.** A definition's own limit of agents, a step's `max` and a pool a plan names apply under it as they did. Threads the user starts and scheduled tasks do not count.
- **A number that cannot be read** or is outside the range counts as 2, so a damaged file does not stop workflows. A change to one is refused, saying the range.
- **Who may change it:** a connection with `settings:write`, as for any setting that lets nothing reach others.

The places are in `crates/server-scheduled/src/workflows/pools.rs`.

## Publishing

One operation sends something where others see it: `pull-request.create`. Its definition cannot make it do so by itself, however it is written.

- **The question is part of the plan.** The compiler puts `<id>/prepare` and the question `<id>/confirm` before the step that publishes, and `Plan::validate` refuses a plan in which anything but a choice that approves something leads to a step of the server's own that publishes. So the steps a person approves the definition by, and the flow of each run, show the question before the step marked as publishing (`access.publishes`).
- **What is confirmed is what goes out.** The answer keeps the draft: the repository, the branches, the title, the text, the commit and the tree of the worktree's files. It is refused when any file changed since the question was asked, and what is pushed is that tree, whatever happened in the worktree afterwards.
- **Only a person starts it**, as [any workflow that publishes](#runs).
- **Drafts.** With `"draft": true` a new pull request is opened as a draft. One that is open already stays what it is on GitHub. The question says whether it is about a draft.

How it is pushed, and how a run waits for the checks and the review, is in [Pull requests a run publishes](server-orchestration.md#pull-requests-a-run-publishes).

## What runs without a person

The user can loosen what is above in Settings → Workflows (#1586), which is there while workflows are on. The server keeps it as `workflowAutonomy`, whose defaults are the strict rules:

- **`agentsStart`** (off) lets the agent of a thread start and resume a workflow that publishes something. The modes of its thread are the limit all the same, for each agent's step.
- **`triggersStart`** (off) lets schedules and GitHub triggers start one. A definition still has to say in `on` that they may.
- **`confirmPublishing`** (`always`) says when a person confirms a pull request. With `exceptDrafts` a draft on GitHub goes out by itself, and with `never` any of them.

What the engine makes of it is in `crates/server-scheduled/src/workflows/autonomy.rs`:

- **What it never reaches.** Approving and removing definitions stays with a person. A draft starts nothing, whatever is set, and an answer to any other question is a person's.
- **It counts when something happens**, not when it was saved. A schedule made while `triggersStart` was on skips its runs once it is off, saying why, and an agent that started a run may no longer resume it.
- **A pull request the settings confirm** passes the same checks as one a person does: its files must be as they were read, and only the draft kept with the answer is pushed. With `exceptDrafts` it is also left alone when it is no draft any more by then.
- **A person is asked after all** when one of these checks fails, when it could not be published and the run is resumed, or when the setting was made stricter before it went out. A question that is open already stays open.
- **What is kept of it.** The answer names the setting and its value where another one names the person (`by`), and clients read `automatic` with the decision. So the run's page says of each pull request whether a person confirmed it, and on which client, or the settings did.

Who may change it:

- **A connection with both `settings:write` and `access:write`**, as for what lets agents into other apps (`crates/server-auth/src/scopes.rs`). One that may only start workflows and approve definitions may not, and [the remote listener](server.md#the-remote-listener) gives neither scope.
- **No tool of an agent** changes it. Agents are told that the setting is there, so that they can tell the user.
- **No file does.** The server follows `settings.json` as it changes on disk, so an agent that edits files could allow itself what only the user may. The setting is kept in `userdata/secrets` instead (`crates/server-store/src/settings/workflow_autonomy.rs`), the key in `settings.json` means nothing, and a backup does not carry it. What cannot be read there counts as the strict default.

The limit is that of [the approval](#drafts-and-approval): an agent with full access to your account can write the server's folder and its database, and nothing the server checks holds against that.

## The file

[`guide.md`](../crates/server-scheduled/src/workflows/definitions/guide.md) describes every field, and how a definition gets from a draft to a run. Agents read the same text with the tool `workflow_guide`, together with the examples above, so there is one description of the format. Change it there when the format changes.
