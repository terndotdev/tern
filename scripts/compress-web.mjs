// Compresses the files of a built web client that gain from it, beside each: `x.js.br` in Brotli
// and `x.js.gz` in gzip. tern-server sends a browser the form it takes
// (crates/server/src/own/web_client.rs), so nothing is compressed for a request and the best
// levels cost only the build. The file itself stays, for who takes neither.
//
// usage: node scripts/compress-web.mjs <dist folder of the web client>
import * as fs from "node:fs";
import * as path from "node:path";
import { brotliCompressSync, constants, gzipSync } from "node:zlib";

const [dist] = process.argv.slice(2);
if (!dist) {
  console.error("usage: node scripts/compress-web.mjs <dist folder of the web client>");
  process.exit(2);
}

/** What is not compressed already, as images and fonts are. */
const TEXT = /\.(?:m?js|css|svg)$/;
const MODULE = /\.wasm$/;

const assets = path.join(dist, "assets");
const files = [
  ...fs.readdirSync(assets).map((name) => path.join(assets, name)),
  path.join(dist, "sw.js"),
].filter((file) => TEXT.test(file) || MODULE.test(file));

const sizes = { plain: 0, br: 0, gz: 0 };
for (const file of files) {
  const plain = fs.readFileSync(file);
  const forms = {
    br: brotliCompressSync(plain, {
      params: {
        [constants.BROTLI_PARAM_QUALITY]: constants.BROTLI_MAX_QUALITY,
        [constants.BROTLI_PARAM_LGWIN]: constants.BROTLI_MAX_WINDOW_BITS,
        [constants.BROTLI_PARAM_SIZE_HINT]: plain.length,
        [constants.BROTLI_PARAM_MODE]: TEXT.test(file)
          ? constants.BROTLI_MODE_TEXT
          : constants.BROTLI_MODE_GENERIC,
      },
    }),
    gz: gzipSync(plain, { level: constants.Z_BEST_COMPRESSION }),
  };
  sizes.plain += plain.length;
  for (const [suffix, compressed] of Object.entries(forms)) {
    // A file of a few bytes can grow. It then goes out as it is.
    const smaller = compressed.length < plain.length;
    if (smaller) fs.writeFileSync(`${file}.${suffix}`, compressed);
    sizes[suffix] += smaller ? compressed.length : plain.length;
  }
}
const kb = (bytes) => `${(bytes / 1000).toFixed(0)} KB`;
console.log(
  `Compressed ${files.length} files of ${kb(sizes.plain)} to ${kb(sizes.gz)} with gzip and ${kb(sizes.br)} with Brotli.`,
);
