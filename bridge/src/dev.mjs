// Runs the bridge from source against an upstream checkout that has its
// packages installed: `TERN_UPSTREAM_DIR=<checkout> node --import
// ./src/dev.mjs src/main.ts`. Bare imports resolve as they would inside
// upstream's server, and `#upstream/<path>` names a file in the checkout.
import { registerHooks } from "node:module";
import { realpathSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const upstream = process.env.TERN_UPSTREAM_DIR?.replace(/\/+$/, "");
if (!upstream) {
  process.stderr.write("TERN_UPSTREAM_DIR must name an upstream checkout with its packages installed\n");
  process.exit(2);
}
const upstreamUrl = pathToFileURL(`${upstream}/`).href;
// Bare specifiers resolve from upstream's server package, which depends on
// every provider package the bridge loads.
const anchor = pathToFileURL(`${upstream}/apps/server/src/bin.ts`).href;
// The drivers get Claude's and Codex's text generation from `textGenerationLaunch.ts`, which
// alone imports upstream's (`pack.config.ts` does the same).
// Resolved URLs name real paths, so these do too.
const real = (url) => pathToFileURL(realpathSync(fileURLToPath(url))).href;
const launch = real(new URL("./textGenerationLaunch.ts", import.meta.url));
const replaced = new Set(
  ["ClaudeTextGeneration.ts", "CodexTextGeneration.ts"].map((file) =>
    real(new URL(`apps/server/src/textGeneration/${file}`, upstreamUrl)),
  ),
);

const redirect = (resolved, context) =>
  replaced.has(resolved.url) && context.parentURL !== launch ? { ...resolved, url: launch } : resolved;

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.startsWith("#upstream/")) {
      return redirect(
        next(new URL(specifier.slice("#upstream/".length), upstreamUrl).href, context),
        context,
      );
    }
    const bare =
      !specifier.startsWith(".") &&
      !specifier.startsWith("/") &&
      !specifier.startsWith("#") &&
      !/^[a-z]+:/.test(specifier);
    if (bare && context.parentURL && !context.parentURL.startsWith(upstreamUrl)) {
      return next(specifier, { ...context, parentURL: anchor });
    }
    return redirect(next(specifier, context), context);
  },
});
