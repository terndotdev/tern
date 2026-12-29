// What scripts/benchmark-server.mjs counts of each workload beside its time: the work the server's
// database did for the client and the bytes of the answer (docs/performance.md, "What the database
// does"). For the same data and code each is the same every time, however busy the machine is.
//
// A server that counts takes longer, so the counts have a server and passes of their own.

/** What is counted: the field of `Server.done`, and the unit it has in the result. */
const COUNTED = {
  statements: { field: "statements", unit: "statements" },
  steps: { field: "steps", unit: "steps" },
  "answer-bytes": { field: "answers", unit: "bytes", measure: "answer bytes" },
};

/** How many times the passes that are kept may be tried for. The server's timers go off every
 * few seconds, so on a machine that is not stuck few passes are lost to them. */
const TRIES = 3;

const OLD =
  "this tern-server is from before #1704 and does not count what its database does";

/** What `ask` had the server do. */
export async function during(server, ask) {
  const before = await server.done();
  await ask();
  const after = await server.done();
  return Object.fromEntries(Object.keys(after).map((name) => [name, after[name] - before[name]]));
}

/** Makes `passes` passes that had the server to themselves. In one that did not, what the server
 * did by itself may have been part of what is counted, so another takes its place. */
export async function count(passes, pass) {
  const made = [];
  while (alone(made).length < passes && made.length < passes * TRIES) made.push(await pass());
  return { passes, made };
}

/** The passes that had the server to themselves. One that does not count says nothing of it. */
function alone(made) {
  return made.filter(({ own }) => !own);
}

/** The workloads of the result that hold what was counted of `workload`, and what of it is
 * missing with the reason. */
export function countsOf({ id, version, counts }, { passes, made }) {
  const kept = alone(made);
  const workloads = [];
  const invalid = [];
  for (const [name, { field, ...kind }] of Object.entries(COUNTED)) {
    const samples = kept.map((done) => done[field]);
    const about = `${id}/${name}`;
    if (kept.length < passes) {
      const reason =
        `tern-server did work of its own during all but ${kept.length} of ${made.length} ` +
        `passes, and ${passes} without any are needed`;
      invalid.push({ workload: about, reason });
    } else if (samples.includes(undefined)) {
      invalid.push({ workload: about, reason: OLD });
    } else {
      workloads.push({ id: about, version, counts, ...kind, warm_up: 0, passes: 1, samples });
    }
  }
  return { workloads, invalid };
}
