// Times what a client waits for from a built tern-server: how soon a server with a large database
// is ready, and the reads tern's app makes of it (docs/performance.md, "Server benchmarks"). It also
// counts what the database does for each, which shows a change the time is too noisy to show.
//
// It drives the program from outside, so a build from before this script is measured the same way
// as today's. scripts/benchmark.py builds the program, runs this and keeps the result. By itself
// it prints the result as one JSON document (docs/performance.md, "What a target prints"), and
// none when an answer was not what the database holds or did not come.
//
// The server runs on scratch folders, on loopback, without any agent or anything of the person
// who runs this (benchmark-server/server.mjs), and nothing of it is left afterwards.
//
// usage: node scripts/benchmark-server.mjs [--deadline <seconds>] <tern-server> startup|reads
// --deadline is how long the server may take for one answer, start or stop (default: 60).
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { parseArgs } from "node:util";

const USAGE =
  "usage: node scripts/benchmark-server.mjs [--deadline <seconds>] <tern-server> startup|reads";
/** The first Node that has SQLite without a flag. */
const NEEDED = [22, 13];
/** The shape of the printed document, which scripts/benchmark.py reads. */
const FORMAT = 1;

function stop(message, code) {
  console.error(message);
  process.exit(code);
}

const [major, minor] = process.versions.node.split(".").map(Number);
if (major < NEEDED[0] || (major === NEEDED[0] && minor < NEEDED[1])) {
  stop(`This needs Node ${NEEDED.join(".")} or later, and this is ${process.version}.`, 1);
}
const { BENCHMARKS, REMOVE } = await import("./benchmark-server/workloads.mjs");
const { countsOf } = await import("./benchmark-server/counts.mjs");
const { FIXTURE } = await import("./benchmark-server/dataset.mjs");

function argumentsGiven() {
  try {
    const { values, positionals } = parseArgs({
      options: { deadline: { type: "string", default: "60" } },
      allowPositionals: true,
    });
    const [program, name, ...rest] = positionals;
    const deadline = Number(values.deadline) * 1_000;
    if (rest.length > 0 || !Object.hasOwn(BENCHMARKS, name) || !(deadline > 0)) stop(USAGE, 2);
    return { program: path.resolve(program), name, deadline };
  } catch (error) {
    return stop(`${error.message}\n${USAGE}`, 2);
  }
}

const { program, name, deadline } = argumentsGiven();
const { version, measure, ...rounds } = BENCHMARKS[name];
// The real path, since macOS's temporary folder is behind a link.
const scratch = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "tern-benchmark-server-")));
// However this ends, the servers end first (benchmark-server/server.mjs) and then their files go.
process.on("exit", () => {
  try {
    fs.rmSync(scratch, REMOVE);
  } catch (error) {
    console.error(`Could not remove ${scratch}: ${error.message}. Delete it by hand.`);
  }
});
process.on("SIGINT", () => process.exit(130));
process.on("SIGTERM", () => process.exit(143));

try {
  const workloads = [];
  const invalid = [];
  for (const measured of await measure({ program, scratch, deadline, ...rounds })) {
    const { id, version, counts, passes, samples, counted } = measured;
    const time = { id, version, counts, unit: "ns", warm_up: rounds.warmUp, passes, samples };
    const beside = countsOf(measured, counted);
    workloads.push(time, ...beside.workloads);
    invalid.push(...beside.invalid);
  }
  const document = {
    format: FORMAT,
    benchmark: `tern-server/${name}`,
    version,
    workloads: workloads.map((workload) => ({ ...workload, fixture: FIXTURE })),
    ...(invalid.length > 0 ? { invalid } : {}),
  };
  console.log(JSON.stringify(document, null, 2));
} catch (error) {
  stop(error.message, 1);
}
