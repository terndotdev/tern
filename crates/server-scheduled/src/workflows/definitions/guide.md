# Writing a workflow

A workflow definition is a JSON file that says which agents work on something, in which order, and what a person decides on the way. It is data: its steps are an agent's turn, a question to a person, or one of tern's own operations. None is a shell command, a Node program or a script, and a field tern does not know is refused.

## From draft to run

1. **Look first.** `list_workflows` has the ones there are. Start one that fits, or change it, rather than write another.
2. **Write it, and check it** with `save_workflow_draft` and `"validateOnly": true` until nothing is wrong with it. A refusal names the step and the problem.
3. **Save it**, without `validateOnly`. It is a draft now, and no run starts from a draft.
4. **Ask the user to approve it.** Only a person can, in tern, after reading every prompt and what each agent may do. No tool approves or removes a definition, so do not look for a way around that. Say what it does, what its agents may change, and whether anything is published.
5. **Start it** with `start_workflow` once the user says it is approved: `list_workflows` then says so too. The run keeps the version it started with.
6. **Do not poll.** tern tells your thread when the run ends, needs a person's decision, or is paused by a failure.

To change a definition, read it with `read_workflow_definition`, change its `content`, and save that with `madeFrom` set to the `hash` you read. The version that was approved stays in use until a person approves the new one.

## What makes a good one

- **Let each agent do as little as its step needs.** Give a step that only reads `approval-required`. You can start a run only when none of its agents works in a mode above your own thread's, and one that can publish only when the user lets agents do that in tern's settings.
- **Put what the run works on in `quotes`, not in the prompt.** The prompt is what the person approves, so it has to say by itself what the agent does.
- **Ask a person before what cannot be taken back**, and let an `ask` step name what it approves.
- **Leave publishing to `pull-request.create`**, which has a person confirm exactly what goes out. Tell the agents before it to publish nothing.
- **Agents who answer the same question work apart**, in `branches`, so one does not follow the other. A step after the `join` compares them.
- **Work that falls into parts goes to one agent for each**, with `forEach`, when only an earlier agent can say what the parts are. Give each `"worktree": "own"` if it changes files, and have a later step merge them.
- **Say what each step hands on**: how the answer is laid out, and what to say when there is nothing to find. Use `returns` when a later step reads a part of it, or the run goes on by it.

## The fields

| Field | What it holds |
| :-- | :-- |
| `format` | `1`. A tern that reads only older formats says to update it. |
| `name` | The name of the file: at most 40 lowercase letters, digits and hyphens |
| `title`, `description` | For whoever picks it |
| `on` | What may start it: `{ "type": "manual" }`, `{ "type": "schedule" }` and `{ "type": "github", "input": "<name>" }`, each at most once. Manual alone when it is left out. A `schedule` in the second one is only a suggestion: a person saves the schedule. The third is for issues and pull requests, whose text goes in that input, one of type `text`: a person saves which ones. |
| `inputs` | What a start gives: `name`, `type` (`project` or `text`), `required`, `maxLength` and `description`. A definition with an agent has one `project`. |
| `roles` | The agents, by `name`, with a `description`. `agent` is the one the role has when a start names no other (`instanceId`, `model` and `options`); a role without it takes the project's own model. A start gives a role another agent as an input of its name. |
| `start` | The first step, or branches (see Next) |
| `steps` | At most 50, each with an `id` and exactly one of `agent`, `ask` and `do`. One with `agent` can have `forEach`, and one that does `pull-request.create` can have `unconfirmed`. |

A definition is at most 100 KiB long. It has nothing in it that an agent reads and a person would not see, so control characters, the characters that turn the direction of text and Unicode's invisible tags are refused.

### `agent`

One turn of an agent, in a thread of its own. An agent that ends its turn to wait for a command it runs in the background, as tern tells it to for a long build or test run, is not done: the step goes on until it waits for nothing more, and its answer is the last thing it said then. So a prompt need not say how to wait. What an agent leaves running without waiting for it, such as a dev server, does not keep the step open.

- `role`, and `prompt`: fixed words, with nothing filled in. What the run works on goes in `quotes`, each a `tag` and where it is `from`, and is added after the prompt in that tag. So the approved prompt is all that an agent is told besides its material, and what tern says of `returns`.
- `access`: `approval-required`, `auto-accept-edits`, `auto` or `full-access`. The last two let an agent push or post without asking, so a schedule or GitHub starts a definition with one of them only when the user lets them in tern's settings. `"publishes": true` says the same of an agent whose prompt has it publish something in another mode.
- `worktree`: a name for a worktree the run owns, which steps share by naming it too. `base` is the input with the branch to start it from. Without `worktree` the agent works in the project's folder.
- `continues`: an earlier step of the same role, access and worktree whose thread it goes on in.
- `timeoutMinutes`: at most 1,440, which is also what it is without one. It counts from the start of the step, with the time the agent waits for its commands.
- `returns`: what the agent returns as data (below).

### `returns`

The shape of one JSON object that the agent ends its last message with, as a JSON Schema:

```json
"returns": {
  "type": "object",
  "properties": {
    "verdict": { "type": "string", "enum": ["ready", "unclear"] },
    "tasks": {
      "type": "array", "maxItems": 6,
      "items": {
        "type": "object",
        "properties": { "title": { "type": "string" } },
        "required": ["title"]
      }
    }
  },
  "required": ["verdict", "tasks"]
}
```

- tern asks for the object after everything else in the prompt, with the schema. It keeps the object only when it has the shape. Otherwise the step fails and says what differs, and the run pauses until a person resumes it, which asks the agent again.
- The types are `object`, `array`, `string`, `number`, `integer` and `boolean`, at most 8 levels deep. Each can have a `description`. An object has `properties` and `required`, an array `items`, `minItems` and `maxItems`, and a string `enum` and `maxLength`. A keyword tern does not check is refused, and a field the schema does not name is never taken, which `"additionalProperties": false` can say too.
- Other steps read it as the field `returns`, or a part of it by its path, such as `returns.verdict`. Only what is `required` can be read, since nothing else is always there. A quote of a text is that text, and a quote of anything else is its JSON.
- The step's `next` can go on by a text in it. When that has an `enum`, a case can only be one of its values.

### `forEach`

A step with `forEach` beside its `agent` has one agent work on each item of a list that an earlier one returned:

```json
{
  "id": "worker",
  "forEach": { "step": "split", "field": "returns.tasks" },
  "max": 3,
  "agent": {
    "role": "worker", "access": "auto-accept-edits", "worktree": "own",
    "prompt": "Make the part that is described below.",
    "quotes": [{ "tag": "title", "from": { "item": true, "field": "title" } }]
  },
  "next": "merge"
}
```

- The list has a `maxItems` of at most 20, so whoever approves the definition knows how many agents it can start. Once it is there, the run has the steps `worker-1`, `worker-2` and so on, one for each item in its order. No other step or worktree can have such a name.
- `max` is how many work at once, up to 20. Across all workflows, no more agents work at once than the user set in Settings → Workflows, from 1 to 20 and 2 unless they changed it. The others wait in line, whatever `max` says.
- Each agent is told its item by a quote from `{ "item": true }`, or from a `field` of it. At least one quote has to be.
- `"worktree": "own"` gives each a worktree to itself. They work side by side, so no other name is taken here. Without it they share the project's folder, which is for agents that only read.
- `next` is the one step that waits for all of them. A list with nothing in it goes straight there. `minItems` keeps that from happening.
- A step after them that quotes `{ "step": "worker" }` gets every answer, in the tags `<tag>-1`, `<tag>-2` and so on, which share the length one quote can have. The field `returns` is the list of what each returned. `worktree-changes` of the step reads all of their worktrees, and says which branch each part is on for an agent to merge. A question whose `references` name it links all of their threads.

### `ask`

A question to a person. It has a `title`, a `text` (words, or where they are from), `references` to steps whose threads it links, and `choices`. A choice has a `value`, a `description`, `requireReason`, its own `next`, and `approves`: the `worktree-changes` step whose changes it approves, so it is refused when they changed since. `unanswered` is where the run goes when the question is withdrawn; it stops without one.

### `do`

- `worktree-changes` with `{ "step": … }` reads what that agent's worktree holds: `patch`, `files`, `added`, `deleted`, `branch`, `baseRef` and `baseCommit`. Of a step with `forEach` it has the first four, for all the worktrees together, and no question can approve it: have an agent merge them first.
- `summarize-review` with `{ "work": …, "changes": …, "review": …, "last": false }` says how a round of work and its review went, as Implement and review does. It reads the last lines of the two agents, `Verification: passed`, `failed` or `not run` and `Review: clean` or `findings`, so their prompts ask for them. An agent whose step `returns` something says it there instead, in a required text `verification` or `review` whose `enum` has only those words. Its fields are `result` (`to-fix`, `clean` or `unclear`), `verification`, `review` and `text`, which is what a person reads. With `last`, the text says that no round follows.
- `pull-request.create` with `{ "changes": …, "title": …, "body": …, "base": …, "draft": false }` publishes what a `worktree-changes` step read as a pull request on GitHub, or updates the open one of the worktree's branch. `title`, `body` and `base` are words or where they are from, and the last two can be left out: an open pull request then keeps its description and its base, and a new one has none and goes into the branch the worktree started from. With `"draft": true` a new one is opened as a draft, and an open one stays what it is.
  - **A person confirms each one first.** The step stands for three in the plan: `<id>/prepare` works out what would go out, `<id>/confirm` shows a person where it goes, its commits, how much changed, its title and its text, and `<id>` publishes exactly that. No definition leaves out the question or answers it for them, and only a person starts one with this step. The user can let agents, schedules and GitHub start them too, and have drafts or every pull request go out unasked. That is in tern's settings, which only they change: tell them of it when they want less to confirm, and write the definition so that it works either way.
  - `unconfirmed` beside `with` is where the run goes when they leave it or the question is withdrawn. It stops without one.
  - tern commits what is not committed yet, with the title as the message, and pushes without force and without the repository's Git hooks. Its fields are `result` (`opened` or `updated`), `url`, `number`, `repository`, `branch`, `base`, `commit` and `title`.
- `pull-request.checks` with `{ "pullRequest": …, "timeoutMinutes": … }` waits until the checks of the pull request that step published have finished: the required ones, or all when none is required. `result` is `passed`, `failed` or `none`, the last when no check came in 15 minutes, and `text` names those that failed.
- `pull-request.review` with the same waits until someone who can write to the repository approves the pull request or asks for changes after it was published. `result` is `approved` or `changes-requested`, and `text` has what they wrote.
- Both waits end as `merged` or `closed` when the pull request does, and as `timed-out` after `timeoutMinutes`: a day without one, and at most 43,200, which is 30 days. Give each such result a way on with `otherwise`. They last through restarts of tern and take no agent's place, so do not have an agent wait for GitHub. `commit` and `url` say what the result is about. What others wrote on GitHub is in `text`, so give it to an agent as a quote.

### Next

What follows a step is one of these. A step without `next` ends the run as completed.

- `"review"`: a step by its id.
- `{ "branches": ["a", "b"], "join": "compare" }`: steps side by side, then the one that waits for all of them.
- `{ "on": "result", "cases": [{ "is": "to-fix", "next": … }], "otherwise": … }`: by a text field of the step's own output, or of what its agent `returns`.
- `{ "end": "completed", "detail": …, "result": { "step": … } }`: the end, which is `completed`, `stopped` or `skipped`.

A step reads `{ "input": … }` or `{ "step": …, "field": … }`, with `"optional": true` for a step that only some paths run. An agent's step has the fields `answer` and `model`, and `returns` when it declares that. Everything read must be there on every path, and steps cannot go round in a cycle. A definition that breaks a rule is refused with the step and what is wrong with it.
