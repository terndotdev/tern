// Fails when the WebAssembly of the web client is larger than this limit, which the browser
// loads before its first list. Rules that move into tern-state add to it, and nobody sees that
// otherwise (docs/web.md, "The module's size"). When a change is worth its size, raise the limit
// with it and say so in the pull request.
//
// usage: node scripts/check-web-module.mjs [<module>], after scripts/build-web-state
import * as fs from "node:fs";
import { fileURLToPath } from "node:url";
import * as zlib from "node:zlib";

/** In bytes of gzip, as a phone over plain HTTP loads it. It was 1,240 KB on 2027-01-03. */
const LIMIT = 1_300_000;

const built = fileURLToPath(new URL("../web/src/state/pkg/tern_web_bg.wasm", import.meta.url));
const [module = built] = process.argv.slice(2);
if (!fs.existsSync(module)) {
  console.error(`There is no module at ${module}. Build it with scripts/build-web-state.`);
  process.exit(1);
}
const whole = fs.readFileSync(module);
const size = zlib.gzipSync(whole, { level: 9 }).length;
const kb = (bytes) => `${(bytes / 1000).toFixed(0)} KB`;
const sizes = `${kb(whole.length)}, ${kb(size)} with gzip`;
if (size > LIMIT) {
  console.error(
    `The module is ${sizes}, over the limit of ${kb(LIMIT)} with gzip. See what made it larger, ` +
      "or raise LIMIT in scripts/check-web-module.mjs and say why in the pull request.",
  );
  process.exit(1);
}
console.log(`The module is ${sizes}. The limit is ${kb(LIMIT)} with gzip.`);
