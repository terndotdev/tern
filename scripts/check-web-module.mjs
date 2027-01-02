// Fails when the WebAssembly of a built web client is larger than this limit, which the browser
// loads before its first list. Rules that move into tern-state add to it, and nobody sees that
// otherwise (docs/web.md, "The module's size"). When a change is worth its size, raise the limit
// with it and say so in the pull request.
//
// usage: node scripts/check-web-module.mjs <dist folder made with TERN_WEB_STATE=1>
import * as fs from "node:fs";
import * as path from "node:path";

/** In bytes of gzip, as a phone over plain HTTP loads it. It was 789 KB on 2027-01-02. */
const LIMIT = 850_000;

const [dist] = process.argv.slice(2);
if (!dist) {
  console.error("usage: node scripts/check-web-module.mjs <dist folder made with TERN_WEB_STATE=1>");
  process.exit(2);
}
const assets = path.join(dist, "assets");
const module = fs.readdirSync(assets).find((name) => /^tern_web_bg-.*\.wasm$/.test(name));
if (!module) {
  console.error(`${assets} has no module. Build it with TERN_WEB_STATE=1 scripts/bundle-web.sh.`);
  process.exit(1);
}
const size = (suffix) => fs.statSync(path.join(assets, module + suffix)).size;
const kb = (bytes) => `${(bytes / 1000).toFixed(0)} KB`;
const sizes = `${kb(size(""))}, ${kb(size(".gz"))} with gzip and ${kb(size(".br"))} with Brotli`;
if (size(".gz") > LIMIT) {
  console.error(
    `The module is ${sizes}, over the limit of ${kb(LIMIT)} with gzip. See what made it larger, ` +
      "or raise LIMIT in scripts/check-web-module.mjs and say why in the pull request.",
  );
  process.exit(1);
}
console.log(`The module is ${sizes}. The limit is ${kb(LIMIT)} with gzip.`);
