// What scripts/benchmark-server.mjs times: a server's start on a large database, and the reads
// tern's app makes of a running one. Every answer is checked against the database it was read
// from, outside the timed region, and one that does not match fails the benchmark. Then the same
// is asked of a server that counts what its database does (counts.mjs).
import * as fs from "node:fs";
import * as path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";

import { count, during } from "./counts.mjs";
import {
  LONG_THREAD, LONG_TURNS, MESSAGES_A_TURN, ROWS_A_TURN, counts, fill, readRecording,
} from "./dataset.mjs";
import { Server, isolate } from "./server.mjs";

const ROOT = fileURLToPath(new URL("../../", import.meta.url));

const SHELL = "orchestration.subscribeShell";
const THREAD = "orchestration.subscribeThread";

/** How many of the newest turns the server sends when it opens a thread, and how many older ones
 * a page of its history has (`MAX_USER_TURNS` and `OLDER_USER_TURN_LIMIT` in
 * crates/server-projection-model/src/paging.rs). */
const RECENT_TURNS = 10;
const OLDER_TURNS = 20;
/** How many events a client that comes back has missed. Past 128 of a thread, or 1,000 of the
 * shell, the server sends a snapshot in their place. */
const MISSED_THREAD_EVENTS = 120;
const MISSED_SHELL_EVENTS = 500;

/** Each benchmark's `version` goes up when it times its workloads another way, such as with
 * another number of samples (docs/performance.md, "What a target prints"). `counted` is how many
 * passes are counted, each of which takes a start of the server in `startup`. */
export const BENCHMARKS = {
  startup: { version: 1, warmUp: 2, samples: 15, counted: 5, measure: startup },
  reads: { version: 1, warmUp: 5, samples: 30, counted: 10, measure: reads },
};

/** No provider starts, nothing is fetched, and no thread is settled for its age, which would
 * make a run depend on its day. */
const SETTINGS = {
  enableProviderUpdateChecks: false,
  providerInstances: Object.fromEntries(
    ["codex", "claudeAgent", "antigravity"].map((driver) => [driver, { driver, enabled: false }]),
  ),
  sidebarAutoSettleAfterDays: null,
  sidebarAutoSettleOnMerge: false,
};

/** How a folder goes, also while Windows still closes a file in it. */
export const REMOVE = { recursive: true, force: true, maxRetries: 10, retryDelay: 100 };

/** Fails unless the answer holds what the database does: a number, or the same ids in order. */
function expect(what, expected, found) {
  if (String(found) === String(expected)) return;
  const told = (value) => (Array.isArray(value) ? `${value.length} (${ends(value)})` : value);
  throw new Error(
    `Expected ${told(expected)} ${what}, got ${told(found)}. If the server answers something ` +
      "else on purpose, change what scripts/benchmark-server/workloads.mjs expects and raise the " +
      "workload's version.",
  );
}

function ends(ids) {
  return ids.length > 1 ? `${ids[0]} to ${ids.at(-1)}` : ids[0];
}

/** The snapshot an answer opens with. */
function snapshotIn([item]) {
  if (item?.kind !== "snapshot") throw new Error(`Expected a snapshot, got ${item?.kind}`);
  return item;
}

/** The projection's lists, which a complete snapshot has whole, and the table of each. */
const PARTS = {
  runs: "runs",
  attempts: "run_attempts",
  nodes: "nodes",
  messages: "messages",
  plans: "plans",
  providerTurns: "provider_turns",
  turnItems: "turn_items",
  checkpoints: "checkpoints",
};

/** A server's base folder with the data, for the runs to start on, and what it holds.
 *
 * The server makes the tables itself, so each build is measured on its own. Then it starts once
 * on the rows, and closes the sessions the recording left open as it does after a crash. */
async function prepare({ program, scratch, deadline }) {
  const setup = { program, env: isolate(scratch), deadline };
  const base = path.join(scratch, "prepared");
  const state = path.join(base, "userdata");
  const file = path.join(state, "statev2.sqlite");

  fs.mkdirSync(state, { recursive: true });
  fs.writeFileSync(path.join(state, "settings.json"), JSON.stringify(SETTINGS));
  // The next compaction of the events is six hours from the last one, which this says was now.
  fs.writeFileSync(path.join(state, "compacted-at-v2"), String(Date.now()));
  await Server.run(setup, base);
  // The projects' folders are only named, so the server finds nothing to run Git in.
  fill(file, readRecording(ROOT), path.join(scratch, "projects"));
  await Server.run(setup, base);

  const database = new DatabaseSync(file);
  try {
    // All of it goes into the one file, which a copy of the folder then has.
    database.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    return { setup, base, ...heldBy(database) };
  } finally {
    database.close();
  }
}

/** What the answers are checked against, read once the server has closed what was open. */
function heldBy(database) {
  const ids = (id, from) =>
    database.prepare(`SELECT ${id} AS id FROM ${from}`).all().map((row) => row.id);
  const long = `WHERE thread_id = '${LONG_THREAD}'`;
  return {
    holds: counts(database),
    projects: ids("project_id", "projection_projects").sort(),
    threads: ids("thread_id", "orchestration_v2_projection_threads").sort(),
    rows: ids("turn_item_id", `orchestration_v2_projection_turn_items ${long} ORDER BY ordinal`),
    parts: Object.entries(PARTS).map(([part, table]) => [
      part,
      ids("COUNT(*)", `orchestration_v2_projection_${table} ${long}`)[0],
    ]),
    shellEvents: lastEvents(database, MISSED_SHELL_EVENTS, "aggregate_kind = 'thread'"),
    threadEvents: lastEvents(database, MISSED_THREAD_EVENTS, `stream_id = '${LONG_THREAD}'`),
  };
}

/** What a client that missed the last `count` events of those `which` selects comes back with
 * (`after`), and what it has to get: the threads they changed, and the things in them. */
function lastEvents(database, count, which) {
  const events = database
    .prepare(
      `SELECT sequence, stream_id AS thread,
         event_type || ' ' || json_extract(payload_json, '$.id') AS thing
       FROM orchestration_events WHERE ${which} ORDER BY sequence DESC LIMIT ${count + 1}`,
    )
    .all();
  const after = events.pop().sequence;
  const distinct = (field) => [...new Set(events.map((event) => event[field]))].sort();
  return {
    after,
    latest: events[0].sequence,
    threads: distinct("thread"),
    things: distinct("thing"),
  };
}

/** Starts a server on a copy of `base` that is gone afterwards, and gives it to `use`. */
async function runOnCopy(setup, base, use) {
  // Another name each time, since Windows may take a moment to let go of the last one.
  const copy = fs.mkdtempSync(`${base}-`);
  fs.cpSync(base, copy, { recursive: true, mode: fs.constants.COPYFILE_FICLONE });
  const result = await Server.run(setup, copy, use);
  fs.rmSync(copy, REMOVE);
  return result;
}

/** Starts a server again and again, each on a copy of its own, and times how soon a client with
 * the app's session gets an answer, and then its first list of the projects and threads. */
async function startup(run) {
  const { setup, base, holds, projects, threads, shellEvents } = await prepare(run);
  const list = async (server) => {
    const { time, items } = await server.synchronize(SHELL, {});
    const { snapshot } = snapshotIn(items);
    expect("projects", projects, snapshot.projects.map((project) => project.id).sort());
    expect("threads", threads, snapshot.threads.map((thread) => thread.id).sort());
    expect("as the latest event", shellEvents.latest, snapshot.snapshotSequence);
    return time;
  };

  const ready = [];
  const shell = [];
  for (let round = 0; round < run.warmUp + run.samples; round += 1) {
    await runOnCopy(setup, base, async (server) => {
      const time = await list(server);
      if (round < run.warmUp) return;
      ready.push(server.ready);
      shell.push(time);
    });
  }

  const starts = [];
  const lists = await count(run.counted, () =>
    runOnCopy({ ...setup, counting: true }, base, async (server) => {
      // Its timers have their first round by now, and what they do is not the start's. So only
      // what came before it listened tells whether some of the start is not counted.
      starts.push({ ...(await server.done()), own: server.begun?.own });
      await server.settle();
      return during(server, () => list(server));
    }),
  );

  const listed = { projects: projects.length, threads: threads.length };
  return [
    {
      id: "ready", version: 1, counts: holds, passes: 1, samples: ready,
      counted: { passes: starts.length, made: starts },
    },
    {
      id: "first-shell", version: 1, counts: listed, passes: 1, samples: shell, counted: lists,
    },
  ];
}

/** Makes each read of a running server again and again. */
async function reads(run) {
  const { setup, base, ...data } = await prepare(run);
  // Before the timed server changes the data as it stops.
  const counted = await runOnCopy({ ...setup, counting: true }, base, async (server) => {
    const found = new Map();
    for (const { id, read } of await workloadsOf(server, data)) {
      // The first answer lacks what the server looks up meanwhile, as the projects' repositories.
      await read();
      await server.settle();
      found.set(id, await count(run.counted, () => during(server, read)));
    }
    return found;
  });
  return Server.run(setup, base, async (server) => {
    const measured = [];
    for (const { read, ...workload } of await workloadsOf(server, data)) {
      const samples = [];
      for (let index = 0; index < run.warmUp + run.samples; index += 1) {
        let total = 0;
        for (let pass = 0; pass < workload.passes; pass += 1) total += await read();
        if (index >= run.warmUp) samples.push(total);
      }
      measured.push({ ...workload, samples, counted: counted.get(workload.id) });
    }
    return measured;
  });
}

/** The reads, each of which checks what it got and returns how long it took. Its counts also hold
 * what the build itself decides, so two builds whose reads did other work are not compared. */
async function workloadsOf(server, { rows, parts, shellEvents, threadEvents }) {
  const threadId = LONG_THREAD;
  const shown = (projection) => projection.visibleTurnItems.map((row) => row.sourceItemId);
  const recent = rows.slice(-RECENT_TURNS * ROWS_A_TURN);
  const older = rows.slice(-(RECENT_TURNS + OLDER_TURNS) * ROWS_A_TURN, -recent.length);

  // What tern's app asks for when it opens a thread (crates/backend/src/lib.rs).
  const opening = { threadId, acceptBoundedSnapshot: true, acceptQuestions: true };
  const open = async () => {
    const { time, items } = await server.synchronize(THREAD, opening);
    const { projection, questions, historyCursor } = snapshotIn(items);
    expect("of the newest rows", recent, shown(projection));
    expect("of the newest items", recent, projection.turnItems.map((item) => item.id));
    expect("messages", RECENT_TURNS * MESSAGES_A_TURN, projection.messages.length);
    return { time, questions: questions?.length ?? 0, historyCursor };
  };
  // A server that cannot read the questions leaves them out, and one from before #1656 has none.
  const { questions, historyCursor } = await open();
  if (questions > 0) expect("questions", LONG_TURNS, questions);
  const openAgain = async () => {
    const again = await open();
    expect("questions, as at first", questions, again.questions);
    return again.time;
  };
  const complete = async () => {
    const { time, items } = await server.synchronize(THREAD, { threadId });
    const { projection } = snapshotIn(items);
    expect("rows", rows, shown(projection));
    for (const [part, size] of parts) expect(part, size, projection[part].length);
    return time;
  };
  const resumeThread = async () => {
    const { time, items } = await server.synchronize(THREAD, {
      ...opening,
      afterSequence: threadEvents.after,
    });
    const events = items.filter((item) => item.kind === "event");
    // The server leaves out an update that a later one replaces, so the events are not counted.
    const things = new Set(events.map(({ event }) => `${event.type} ${event.payload.id}`));
    expect("things that changed", threadEvents.things, [...things].sort());
    expect("as the latest event", threadEvents.latest, events.at(-1).sequence);
    return time;
  };
  const readHistory = async () => {
    const { time, page } = await server.history(threadId, historyCursor);
    expect("older rows", older, page.items.map((row) => row.sourceItemId));
    return time;
  };
  const resumeShell = async () => {
    const { time, items } = await server.synchronize(SHELL, { afterSequence: shellEvents.after });
    const threads = items.filter((item) => item.kind === "thread.updated");
    expect("changed threads", shellEvents.threads, threads.map((item) => item.thread.id).sort());
    return time;
  };

  return [
    {
      id: "long-thread/bounded", version: 1, counts: { rows: recent.length, questions },
      passes: 3, read: openAgain,
    },
    {
      id: "long-thread/complete", version: 1, counts: { rows: rows.length }, passes: 1,
      read: complete,
    },
    {
      id: "long-thread/resume", version: 1,
      counts: { events: MISSED_THREAD_EVENTS, changes: threadEvents.things.length },
      passes: 8, read: resumeThread,
    },
    {
      id: "long-thread/history-page", version: 1, counts: { rows: older.length }, passes: 4,
      read: readHistory,
    },
    {
      id: "shell/resume", version: 1,
      counts: { events: MISSED_SHELL_EVENTS, threads: shellEvents.threads.length },
      passes: 3, read: resumeShell,
    },
  ];
}
