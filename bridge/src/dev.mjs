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
// Some upstream modules are stood in for by tern's (`pack.config.ts` does the same): the
// drivers get Claude's and Codex's text generation from `textGenerationLaunch.ts`, and
// Antigravity's driver its adapter and its sessions' runtime from `antigravityAdapter.ts` and
// `antigravityRuntime.ts`, and Claude's driver its model routes from `claudeModelRoutes.ts`.
// Codex gets a stand-in for its session adapter. Resolved URLs name real paths.
const real = (url) => pathToFileURL(realpathSync(fileURLToPath(url))).href;
const ours = (file) => real(new URL(`./${file}`, import.meta.url));
const theirs = (file) => real(new URL(`apps/server/src/${file}`, upstreamUrl));
const antigravityDriver = theirs("provider/Drivers/AntigravityDriver.ts");
const claudeDriver = theirs("provider/Drivers/ClaudeDriver.ts");
// The upstream module, its stand-in, and the only module it stands in for (all when unset).
const replacements = new Map([
  [theirs("orchestration-v2/Adapters/CodexAdapterV2.ts"), { by: ours("codexAdapter.ts") }],
  [theirs("textGeneration/ClaudeTextGeneration.ts"), { by: ours("textGenerationLaunch.ts") }],
  [theirs("textGeneration/CodexTextGeneration.ts"), { by: ours("textGenerationLaunch.ts") }],
  [
    theirs("orchestration-v2/Adapters/AntigravityAdapterV2.ts"),
    { by: ours("antigravityAdapter.ts"), for: antigravityDriver },
  ],
  [
    theirs("provider/acp/AntigravityAcpSupport.ts"),
    { by: ours("antigravityRuntime.ts"), for: antigravityDriver },
  ],
  [
    theirs("provider/ClaudeCodeModelRoutes.ts"),
    { by: ours("claudeModelRoutes.ts"), for: claudeDriver },
  ],
]);

const redirect = (resolved, context) => {
  const replacement = replacements.get(resolved.url);
  if (
    replacement === undefined ||
    context.parentURL === replacement.by ||
    (replacement.for !== undefined && context.parentURL !== replacement.for)
  ) {
    return resolved;
  }
  return { ...resolved, url: replacement.by };
};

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
