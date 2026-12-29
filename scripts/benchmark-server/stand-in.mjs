// A stand-in for tern-server that fails scripts/benchmark-server.mjs in one way, or answers its
// `startup` benchmark as the server does. scripts/test_benchmark_server.py runs it, so what the
// driver does when a server fails is tested without building one.
//
// `counts` also says what its database does when it is asked to, `busy` does something of its own
// at its start and beside each answer, and `answers` is a server from before that.
//
// usage: node stand-in.mjs <mode> <log> --own <base folder> [what else tern-server takes]
// Each start adds a line to <log>: its process, its environment and what its PATH starts with.
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import { createServer } from "node:http";
import * as path from "node:path";
import { DatabaseSync } from "node:sqlite";

const SCHEMA = new URL(
  "../../crates/server-store/src/baseline/statev2-baseline.sql",
  import.meta.url,
);
const [mode, log, ...given] = process.argv.slice(2);
const programs = fs.readdirSync(process.env.PATH.split(path.delimiter)[0]);
fs.appendFileSync(log, `${JSON.stringify({ pid: process.pid, env: process.env, programs })}\n`);

// What it says its database did: a client's statements, their steps, and its own statements.
const work = [60, 2_000, mode === "busy" ? 1 : 0];
const counting = process.env.TERN_DATABASE_WORK === "1" && ["counts", "busy"].includes(mode);
function tell() {
  if (counting) console.log(`tern-server database work ${work.join(" ")}`);
}

process.stdin.on("data", (asked) => String(asked).split("\n").slice(1).forEach(tell));
// `deaf` goes on after its input closed, as a server that hangs does.
process.stdin.on("end", () => mode === "deaf" || process.exit(0));

if (mode === "exits") {
  for (let line = 0; line < 100; line += 1) console.error(`line ${line} of a long log`);
  console.error("the stand-in cannot open its database");
  process.exit(3);
}
if (mode === "silent") console.error("the stand-in waits");
else serve();

/** Makes the tables of a new folder and listens. */
function serve() {
  const database = new DatabaseSync(
    path.join(given[given.indexOf("--own") + 1], "userdata/statev2.sqlite"),
  );
  if (database.prepare("SELECT COUNT(*) AS n FROM sqlite_schema").get().n === 0) {
    database.exec(fs.readFileSync(SCHEMA, "utf8"));
  }
  const server = createServer();
  server.on("upgrade", (request, socket) => upgrade(request, socket, database));
  server.listen(0, "127.0.0.1", () => {
    console.log("tern-server session token");
    tell();
    console.log(`tern-server listening on http://127.0.0.1:${server.address().port}`);
  });
}

function upgrade(request, socket, database) {
  if (request.headers.authorization !== "Bearer token") return socket.destroy();
  const accept = createHash("sha1")
    .update(`${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
    .digest("base64");
  socket.write(
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
      `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
  );
  let unread = Buffer.alloc(0);
  socket.on("data", (data) => {
    unread = Buffer.concat([unread, data]);
    for (let frame = readFrame(unread); frame; frame = readFrame(unread)) {
      unread = unread.subarray(frame.length);
      if (frame.text) answer(socket, JSON.parse(frame.text), database);
    }
  });
  return socket.on("error", () => {});
}

/** The first of a client's frames in `data`, masked and under 64 KiB as all of them are. */
function readFrame(data) {
  if (data.length < 2) return undefined;
  const short = data[1] & 0x7f;
  const head = short === 126 ? 4 : 2;
  if (data.length < head + 4) return undefined;
  const size = short === 126 ? data.readUInt16BE(2) : short;
  const length = head + 4 + size;
  if (data.length < length) return undefined;
  const mask = data.subarray(head, head + 4);
  const body = Buffer.from(data.subarray(head + 4, length)).map((byte, at) => byte ^ mask[at % 4]);
  return { length, text: (data[0] & 0x0f) === 1 ? body.toString() : undefined };
}

function send(socket, message) {
  const body = Buffer.from(JSON.stringify(message));
  const head = Buffer.alloc(4);
  head.writeUInt8(0x81, 0);
  head.writeUInt8(126, 1);
  head.writeUInt16BE(body.length, 2);
  socket.write(Buffer.concat([head, body]));
}

function answer(socket, { _tag: kind, id, requestId, tag }, database) {
  const exit = (result) => send(socket, { _tag: "Exit", requestId: id ?? requestId, exit: result });
  const chunk = (...values) => send(socket, { _tag: "Chunk", requestId: id ?? requestId, values });
  if (kind === "Interrupt") exit({ _tag: "Failure" });
  if (kind === "Ack" && mode !== "unsynchronized") chunk({ kind: "synchronized" });
  if (kind !== "Request") return;
  if (tag === "server.probe") return exit({ _tag: "Success", value: {} });
  if (mode === "dies") process.exit(9);
  if (mode === "refuses") return exit({ _tag: "Failure", cause: "the shell could not be read" });
  work[0] += 7;
  work[1] += 500;
  if (mode === "busy") work[2] += 1;
  const read = (what, table) => database.prepare(`SELECT ${what} AS id FROM ${table}`).all();
  const threads = read("thread_id", "orchestration_v2_projection_threads");
  return chunk({
    kind: "snapshot",
    snapshot: {
      snapshotSequence: read("MAX(sequence)", "orchestration_events")[0].id,
      projects: read("project_id", "projection_projects"),
      threads: mode === "forgets" ? threads.slice(1) : threads,
    },
  });
}
