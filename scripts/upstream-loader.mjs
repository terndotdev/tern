// Lets `scripts/record-own-baseline.ts` import upstream's code from an upstream checkout that has
// its packages installed (`TERN_UPSTREAM_DIR`): bare imports resolve as they would inside
// upstream's server package, and `#upstream/<path>` names a file in the checkout. Only the
// recorder uses it.
//
//   TERN_UPSTREAM_DIR=<installed checkout> node --import ./scripts/upstream-loader.mjs <script>
import { registerHooks } from "node:module";
import { pathToFileURL } from "node:url";

const upstream = process.env.TERN_UPSTREAM_DIR?.replace(/\/+$/, "");
if (!upstream) {
  process.stderr.write("TERN_UPSTREAM_DIR must name an upstream checkout with its packages installed\n");
  process.exit(2);
}
const upstreamUrl = pathToFileURL(`${upstream}/`).href;
// Bare specifiers resolve from upstream's server package, which depends on every package the
// recorder reads.
const anchor = pathToFileURL(`${upstream}/apps/server/src/bin.ts`).href;

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.startsWith("#upstream/")) {
      return next(new URL(specifier.slice("#upstream/".length), upstreamUrl).href, context);
    }
    const bare =
      !specifier.startsWith(".") &&
      !specifier.startsWith("/") &&
      !specifier.startsWith("#") &&
      !/^[a-z]+:/.test(specifier);
    if (bare && context.parentURL && !context.parentURL.startsWith(upstreamUrl)) {
      return next(specifier, { ...context, parentURL: anchor });
    }
    return next(specifier, context);
  },
});
