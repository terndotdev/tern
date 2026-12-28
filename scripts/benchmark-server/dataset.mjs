// The database scripts/benchmark-server.mjs measures on: the rows upstream recorded for
// tern-server's tests, copied under new ids until there is as much as a person who uses tern
// every day keeps (docs/performance.md, "Server benchmarks").
//
// A copy keeps what was recorded and changes only what has to differ: every id, the project and
// its folder, the times, and in the long thread the places its turns take. So no payload is
// written by hand, and the same recording always gives the same rows.
import * as fs from "node:fs";
import * as path from "node:path";
import { DatabaseSync } from "node:sqlite";

export const FIXTURE = "crates/server/tests/fixtures/own-thread-reads.json";

export const PROJECTS = 20;
/** How often each of the recorded threads below is there. */
const COPIES = 50;
/** The recording's `t-question` is left out: its turn still runs, so every start would end it. */
const RECORDED = ["t-show", "t-command", "t-paged", "t-empty"];
export const THREADS = COPIES * RECORDED.length + 1;

export const LONG_THREAD = "t-long";
export const LONG_TURNS = 200;
/** The recorded thread whose two turns the long one repeats. Each has the message that asked,
 * reasoning, a to-do list, a tool call, a file change, a command, two answers and a checkpoint. */
const LONG_SOURCE = "t-show";
export const ROWS_A_TURN = 9;

/** The project and its folder as the recording names them. */
const PROJECT = "p-main";
const FOLDER = "/W/main";

/** Triggers fill these from the rows, and SQLite keeps the last one itself. */
const DERIVED = new Set([
  "orchestration_v2_projection_thread_item_counts",
  "orchestration_v2_projection_turn_item_counts",
  "sqlite_sequence",
]);
const METADATA = "orchestration_v2_projection_metadata";
const EVENTS = "orchestration_events";

/** What names a row of a thread, a turn or an event. */
const ID_COLUMNS = [
  "thread_id", "scope_id", "provider_session_id", "provider_thread_id",
  "run_id", "node_id", "attempt_id", "provider_turn_id", "turn_item_id", "message_id", "plan_id",
  "checkpoint_id", "effect_id", "command_id", "event_id",
];
/** Those of them that every turn of a thread shares. */
const THREAD_IDS = ID_COLUMNS.slice(0, 4);
/** The tables with a row a thread, which the long thread has once. */
const THREAD_TABLES = new Set([
  "orchestration_v2_projection_checkpoint_scopes",
  "orchestration_v2_projection_provider_session_bindings",
  "orchestration_v2_projection_provider_sessions",
  "orchestration_v2_projection_provider_threads",
  "orchestration_v2_projection_threads",
]);
/** The events and the command that start a thread, which the long thread has once. */
const STARTS = new Set([
  "thread.created", "thread.metadata-updated", "provider-session.attached", "thread.create",
]);

/** Where a turn stands in its thread, in columns and payloads. */
const PLACES = new Set([
  "ordinal", "ordinal_within_scope", "app_run_ordinal", "last_run_ordinal",
  "ordinalWithinScope", "appRunOrdinal", "lastRunOrdinal",
]);
/** An item's ordinal is its turn's times this, plus its place in the turn. */
const ITEM_PLACES = 1_000_000;
const TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;

/** One copy of recorded rows. */
class Copy {
  /** `ids` has the new id of each recorded one, `folder` replaces the project's, and the rows
   * move `minutes` later and `turns` further into their thread. */
  constructor({ ids, folder, minutes, turns = 0 }) {
    Object.assign(this, { ids, folder, minutes, turns });
    /** The new sequence of each recorded event, which a command's receipt names. */
    this.sequences = new Map();
  }

  row(recorded) {
    return Object.fromEntries(
      Object.entries(recorded).map(([column, value]) => [
        column,
        column.endsWith("_json") && value !== null
          ? JSON.stringify(JSON.parse(value, (key, inner) => this.value(key, inner)))
          : this.value(column, value),
      ]),
    );
  }

  value(name, value) {
    if (typeof value === "number") {
      if (name === "result_sequence") return this.sequences.get(value) ?? value;
      if (!PLACES.has(name)) return value;
      return value + this.turns * (value > ITEM_PLACES ? ITEM_PLACES : 1);
    }
    if (typeof value !== "string") return value;
    const id = this.ids.get(value);
    if (id !== undefined) return id;
    if (value.startsWith(FOLDER)) return path.join(this.folder, value.slice(FOLDER.length));
    if (TIME.test(value)) return new Date(Date.parse(value) + this.minutes * 60_000).toISOString();
    return value;
  }
}

/** Adds rows to the database, and gives events the sequences and versions that follow. */
class Writer {
  #database;
  #inserts = new Map();
  #sequence = 0;
  #versions = new Map();

  constructor(database) {
    this.#database = database;
  }

  row(table, row) {
    let insert = this.#inserts.get(table);
    if (insert === undefined) {
      const columns = Object.keys(row);
      insert = this.#database.prepare(
        `INSERT INTO "${table}" (${columns.map((column) => `"${column}"`).join(", ")}) ` +
          `VALUES (${columns.map(() => "?").join(", ")})`,
      );
      this.#inserts.set(table, insert);
    }
    insert.run(...Object.values(row));
  }

  /** Adds an event after those before it and returns its sequence. */
  event(row) {
    const version = this.#versions.get(row.stream_id) ?? 0;
    this.#versions.set(row.stream_id, version + 1);
    this.#sequence += 1;
    this.row(EVENTS, { ...row, sequence: this.#sequence, stream_version: version });
    return this.#sequence;
  }

  get sequence() {
    return this.#sequence;
  }
}

/** The recorded rows of the project or thread `owner`, by table. */
function rowsOf(seed, owner) {
  const owned = {};
  for (const [table, rows] of Object.entries(seed)) {
    if (DERIVED.has(table) || table === METADATA) continue;
    const found = rows.filter(
      (row) => (row.thread_id ?? row.stream_id ?? row.aggregate_id ?? row.project_id) === owner,
    );
    if (found.length > 0) owned[table] = found;
  }
  return owned;
}

/** Every id the rows name themselves by in `columns`. */
function idsOf(rows, columns = ID_COLUMNS) {
  const all = Object.values(rows).flat();
  return new Set(columns.flatMap((column) => all.map((row) => row[column]).filter(Boolean)));
}

/** The new names of `ids`: the recorded ones with `mark` after them. */
function renamed(ids, mark) {
  return new Map([...ids].map((id) => [id, `${id}~${mark}`]));
}

function write(writer, { [EVENTS]: events, ...rows }, copy) {
  for (const event of events) copy.sequences.set(event.sequence, writer.event(copy.row(event)));
  for (const [table, recorded] of Object.entries(rows)) {
    for (const row of recorded) writer.row(table, copy.row(row));
  }
}

/** Adds the long thread: the source's turns again and again, each time further on. */
function writeLongThread(writer, rows, ids, folder) {
  const turns = rows.orchestration_v2_projection_runs.length;
  const shared = idsOf(rows, THREAD_IDS);
  const owned = [...idsOf(rows)].filter((id) => !shared.has(id));
  const checkpoints = rows.orchestration_v2_projection_checkpoints;
  const checkpoint = (place) =>
    checkpoints.find((row) => row.ordinal_within_scope === place).checkpoint_id;
  const [before, after] = [checkpoint(0), checkpoint(turns)];

  const laps = LONG_TURNS / turns;
  for (let lap = 0; lap < laps; lap += 1) {
    const first = lap === 0;
    const named = new Map([...ids, ...renamed(owned, `long${lap}`)]);
    // The checkpoint these turns start from is the one the turns before them ended with.
    if (!first) named.set(before, `${after}~long${lap - 1}`);
    const copy = new Copy({ ids: named, folder, minutes: lap, turns: lap * turns });
    const repeated = {};
    for (const [table, recorded] of Object.entries(rows)) {
      // The thread's own rows name its latest turn, so they come with the last lap.
      if (THREAD_TABLES.has(table) && lap !== laps - 1) continue;
      repeated[table] = recorded.filter(
        (row) =>
          first ||
          (row.checkpoint_id !== before && !STARTS.has(row.event_type ?? row.command_type)),
      );
    }
    write(writer, repeated, copy);
  }
}

/** The recorded rows in the repository at `root`. */
export function readRecording(root) {
  return JSON.parse(fs.readFileSync(path.join(root, FIXTURE), "utf8")).seed;
}

/** Fills the empty database `file`, whose tables tern-server made, with the projects' folders
 * named under `workspace`. Returns how much it holds. */
export function fill(file, recording, workspace) {
  const database = new DatabaseSync(file);
  try {
    database.exec("BEGIN IMMEDIATE");
    const writer = new Writer(database);
    const project = rowsOf(recording, PROJECT);
    const projects = Array.from({ length: PROJECTS }, (_, index) => {
      const id = `${PROJECT}-${index}`;
      const folder = path.join(workspace, id);
      const ids = renamed(idsOf(project), id).set(PROJECT, id);
      write(writer, project, new Copy({ ids, folder, minutes: 0 }));
      return { id, folder };
    });

    let threads = 0;
    for (let round = 0; round < COPIES; round += 1) {
      for (const thread of RECORDED) {
        const { id, folder } = projects[threads % PROJECTS];
        const rows = rowsOf(recording, thread);
        const ids = renamed(idsOf(rows), round).set(PROJECT, id);
        write(writer, rows, new Copy({ ids, folder, minutes: threads }));
        threads += 1;
      }
    }

    const source = rowsOf(recording, LONG_SOURCE);
    const ids = renamed(idsOf(source, THREAD_IDS), "long")
      .set(LONG_SOURCE, LONG_THREAD)
      .set(PROJECT, projects[0].id);
    writeLongThread(writer, source, ids, projects[0].folder);

    // The projections have read every event.
    database
      .prepare(
        `UPDATE ${METADATA} SET last_sequence = ? WHERE projection_name = 'thread-projections'`,
      )
      .run(writer.sequence);
    database.exec("COMMIT");
    return counts(database);
  } finally {
    database.close();
  }
}

function counts(database) {
  const count = (table) => database.prepare(`SELECT COUNT(*) AS n FROM ${table}`).get().n;
  return {
    projects: count("projection_projects"),
    threads: count("orchestration_v2_projection_threads"),
    turns: count("orchestration_v2_projection_runs"),
    messages: count("orchestration_v2_projection_messages"),
    rows: count("orchestration_v2_projection_turn_items"),
    events: count(EVENTS),
  };
}
