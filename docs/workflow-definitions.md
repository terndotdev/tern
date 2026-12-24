# Workflow definitions

A workflow definition is a JSON file that says which agents work on something, in which order, and what a person decides on the way. tern compiles it to the same plan its own workflows have ([Second opinion](server-orchestration.md#the-second-opinion-workflow) and the others), so one engine carries both out.

A definition is data. Its steps are an agent's turn, a question to a person, or one of two operations tern has. None is a shell command, a Node program or a script, and a field tern does not know is refused.

[`example.json`](../crates/server-scheduled/src/workflows/definitions/example.json) and [`split.json`](../crates/server-scheduled/src/workflows/definitions/split.json), which has one agent split the work and one make each part, are whole ones, and tern's tests compile them. The code is `crates/server-scheduled/src/workflows/definitions/format.rs`.

## Drafts and approval

- **Where it is.** `userdata/workflows/<name>.json` in the server's base folder ([Where tern keeps its files](server.md#where-tern-keeps-its-files)). A definition is saved over the connection, or its file is written by hand.
- **A file is only ever a draft**, whoever wrote it. No run and no schedule starts from it.
- **A person approves one by its hash.** `workflows.readDefinition` shows the whole content, its steps with what each agent may do, and the hash. `workflows.approveDefinition` names that hash, and is refused as `stale` when the draft has another one by then. So what is approved is what was read.
- **Who may.** Saving, approving and removing need `orchestration:operate`, as starting a run does. For an agent (`Respondent::Agent`), the engine saves and changes drafts, and refuses to approve or remove anything. The tools that let agents ask for that are #1413's.
- **An approved version is kept whole in the database** (`workflow_store`, under `tern/definitions/`), with who approved it and when. Its number goes up with each approval, and a number is never used again, also after the definition was removed. A later draft leaves the versions before it in use.
- **The hash** is `sha256:` and the SHA-256 of the JSON with its keys sorted and no spaces between, so laying the file out again changes nothing, and changing one letter of a prompt does. A version whose content no longer has its hash is not started.

What this does not guard against is a program that can already write to the server's database, which an agent with full access to your account can. The approval keeps definitions, and what agents write through tern, from starting anything by themselves.

## Runs

A run keeps the definition it started with, and its hash, in tern's column `tern_definition_json` of `workflow_runs`. It is written in the transaction that starts the run and reads the approval. The run builds its plan from that alone, so it goes on as it started, also after a restart, when the definition was changed, approved again or removed meanwhile. When what the run keeps no longer has its hash, the run pauses and says so.

A start names the workflow as `custom/<name>` with an approved version, so a definition never stands in for one of tern's own workflows. The rest is as for those: the inputs are checked first, a schedule starts only what publishes nothing, and a person can give steps other agents.

## The file

| Field | What it holds |
| :-- | :-- |
| `format` | `1`. A tern that reads only older formats says to update it. |
| `name` | The name of the file: at most 40 lowercase letters, digits and hyphens |
| `title`, `description` | For whoever picks it |
| `on` | What may start it: `{ "type": "manual" }`, `{ "type": "schedule" }` or both. Manual alone when it is left out. A `schedule` in the second one is only a suggestion: a person saves the schedule. |
| `inputs` | What a start gives: `name`, `type` (`project` or `text`), `required`, `maxLength` and `description`. A definition with an agent has one `project`. |
| `roles` | The agents, by `name`, with a `description`. `agent` is the one the role has when a start names no other (`instanceId`, `model` and `options`); a role without it takes the project's own model. A start gives a role another agent as an input of its name. |
| `start` | The first step, or branches (see [Next](#next)) |
| `steps` | At most 50, each with an `id` and exactly one of `agent`, `ask` and `do`. One with `agent` can have [`forEach`](#foreach). |

A definition is at most 100 KiB long. It has nothing in it that an agent reads and a person would not see, so control characters, the characters that turn the direction of text and Unicode's invisible tags are refused.

### `agent`

One turn of an agent, in a thread of its own.

- `role`, and `prompt`: fixed words, with nothing filled in. What the run works on goes in `quotes`, each a `tag` and where it is `from`, and is added after the prompt in that tag. So the approved prompt is all that an agent is told besides its material, and what tern says of `returns`.
- `access`: `approval-required`, `auto-accept-edits`, `auto` or `full-access`. The last two let an agent push or post without asking, so a definition with one of them is never on a schedule. `"publishes": true` says the same of an agent whose prompt has it publish something in another mode.
- `worktree`: a name for a worktree the run owns, which steps share by naming it too. `base` is the input with the branch to start it from. Without `worktree` the agent works in the project's folder.
- `continues`: an earlier step of the same role, access and worktree whose thread it goes on in.
- `timeoutMinutes`: at most 1,440, which is also what it is without one.
- `returns`: what the agent returns as data ([below](#returns)).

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
- `max` is how many work at once, up to 20. The server lets two agents work at once in all, so a higher `max` waits for that.
- Each agent is told its item by a quote from `{ "item": true }`, or from a `field` of it. At least one quote has to be.
- `"worktree": "own"` gives each a worktree to itself. They work side by side, so no other name is taken here. Without it they share the project's folder, which is for agents that only read.
- `next` is the one step that waits for all of them. A list with nothing in it goes straight there. `minItems` keeps that from happening.
- A step after them that quotes `{ "step": "worker" }` gets every answer, in the tags `<tag>-1`, `<tag>-2` and so on, which share the length one quote can have. The field `returns` is the list of what each returned. `worktree-changes` of the step reads all of their worktrees, and says which branch each part is on for an agent to merge. A question whose `references` name it links all of their threads.

### `ask`

A question to a person. It has a `title`, a `text` (words, or where they are from), `references` to steps whose threads it links, and `choices`. A choice has a `value`, a `description`, `requireReason`, its own `next`, and `approves`: the `worktree-changes` step whose changes it approves, so it is refused when they changed since. `unanswered` is where the run goes when the question is withdrawn; it stops without one.

### `do`

- `worktree-changes` with `{ "step": … }` reads what that agent's worktree holds: `patch`, `files`, `added`, `deleted`, `branch`, `baseRef` and `baseCommit`. Of a step with `forEach` it has the first four, for all the worktrees together, and no question can approve it: have an agent merge them first.
- `summarize-review` with `{ "work": …, "changes": …, "review": …, "last": false }` says how a round of work and its review went, as [Implement and review](server-orchestration.md#the-implement-and-review-workflow) does. It reads the last lines of the two agents, `Verification: passed`, `failed` or `not run` and `Review: clean` or `findings`, so their prompts ask for them. An agent whose step `returns` something says it there instead, in a required text `verification` or `review` whose `enum` has only those words. Its fields are `result` (`to-fix`, `clean` or `unclear`), `verification`, `review` and `text`, which is what a person reads. With `last`, the text says that no round follows.

### Next

What follows a step is one of these. A step without `next` ends the run as completed.

- `"review"`: a step by its id.
- `{ "branches": ["a", "b"], "join": "compare" }`: steps side by side, then the one that waits for all of them.
- `{ "on": "result", "cases": [{ "is": "to-fix", "next": … }], "otherwise": … }`: by a text field of the step's own output, or of what its agent `returns`.
- `{ "end": "completed", "detail": …, "result": { "step": … } }`: the end, which is `completed`, `stopped` or `skipped`.

A step reads `{ "input": … }` or `{ "step": …, "field": … }`, with `"optional": true` for a step that only some paths run. An agent's step has the fields `answer` and `model`, and [`returns`](#returns) when it declares that. Everything read must be there on every path, and steps cannot go round in a cycle. A definition that breaks a rule is refused with the step and what is wrong with it.
