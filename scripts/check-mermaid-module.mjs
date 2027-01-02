// Fails when the module that draws Mermaid diagrams in the web client does not draw as built, or
// is larger than this limit. Its rules have their tests in crates/mermaid. This one looks at what
// only the build has: what crosses to the page and back, and the size (docs/web.md, "Mermaid
// diagrams"). When a change is worth its size, raise the limit with it and say so in the pull
// request.
//
// usage: scripts/build-web-mermaid && node scripts/check-mermaid-module.mjs
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { brotliCompressSync, gzipSync } from "node:zlib";
import { palette } from "../web/src/mermaid/fake.ts";

/** In bytes of gzip, as a phone over plain HTTP loads it. It was 1,119 KB on 2027-01-02. */
const LIMIT = 1_200_000;

const built = new URL("../web/src/mermaid/pkg/", import.meta.url);
if (!fs.existsSync(built)) {
  console.error("There is no module. Build it with scripts/build-web-mermaid.");
  process.exit(1);
}
const bytes = fs.readFileSync(new URL("tern_mermaid_bg.wasm", built));
const { default: init, render } = await import(new URL("tern_mermaid.js", built));
await init({ module_or_path: bytes });

const draw = (source) => render(source, JSON.stringify(palette));
const flowchart = draw("flowchart LR\n  A[시작] --> B[End]");
for (const part of ["<svg", "시작", palette.text, palette.fill, palette.background]) {
  assert.ok(flowchart?.includes(part), `the flowchart has ${part}`);
}
// These two read the clock, which the module takes from the page or does without.
assert.ok(draw("gitGraph\n  commit\n  commit"), "a git graph draws");
assert.ok(draw("gantt\n  dateFormat YYYY-MM-DD\n  A :a, after nothing, 5d"), "a Gantt chart draws");
assert.equal(draw("not a diagram"), undefined);
assert.equal(draw(`flowchart LR\n${"  A --> B\n".repeat(7_000)}`), undefined, "over 64 KB");
assert.throws(() => render("flowchart LR\n  A --> B", '{"dark":true}'), /missing field/);

const kb = (size) => `${(size / 1000).toFixed(0)} KB`;
const gzip = gzipSync(bytes, { level: 9 }).length;
const sizes = `${kb(bytes.length)}, ${kb(gzip)} with gzip and ${kb(brotliCompressSync(bytes).length)} with Brotli`;
if (gzip > LIMIT) {
  console.error(
    `The module is ${sizes}, over the limit of ${kb(LIMIT)} with gzip. See what made it larger, ` +
      "or raise LIMIT in scripts/check-mermaid-module.mjs and say why in the pull request.",
  );
  process.exit(1);
}
console.log(`The module draws. It is ${sizes}. The limit is ${kb(LIMIT)} with gzip.`);
