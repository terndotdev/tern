// Packs the bridge into one module with upstream's own packer settings
// (`apps/server/vite.config.ts`): the packages `scripts/lib/cli-external-packages.ts`
// lists stay outside the bundle, and the rest of upstream's code is inlined.
// `scripts/bundle-bridge.sh` copies this file into a stage folder and runs
// upstream's `vp pack` there, so the upstream checkout is only read.
//
// TERN_UPSTREAM_DIR names the installed checkout, TERN_BRIDGE_SOURCE this
// repository's `bridge/src`, and TERN_BRIDGE_OUT the output folder.
import * as NodePath from "node:path";
import { pathToFileURL } from "node:url";

const upstream = process.env.TERN_UPSTREAM_DIR!.replace(/\/+$/, "");
const source = process.env.TERN_BRIDGE_SOURCE!.replace(/\/+$/, "");
const outDir = process.env.TERN_BRIDGE_OUT!;

const { defineConfig } = await import(
  pathToFileURL(NodePath.join(upstream, "node_modules/vite-plus/dist/index.js")).href
);
const { isExternalCliDependency, shouldBundleCliDependency } = await import(
  pathToFileURL(NodePath.join(upstream, "scripts/lib/cli-external-packages.ts")).href
);

// Bare imports resolve as they would inside upstream's server package, as
// `src/dev.mjs` does when the bridge runs from source.
const anchor = NodePath.join(upstream, "apps/server/src/bin.ts");
// Some upstream modules are stood in for by tern's (`src/dev.mjs` does the same): the drivers
// get Claude's and Codex's text generation from `textGenerationLaunch.ts`, and Antigravity's
// driver its adapter and its sessions' runtime from `antigravityAdapter.ts` and
// `antigravityRuntime.ts`, and Claude's driver its model routes from `claudeModelRoutes.ts`.
// Codex gets a stand-in for its session adapter.
const ours = (file: string) => NodePath.join(source, file);
const theirs = (file: string) => NodePath.join(upstream, "apps/server/src", file);
const antigravityDriver = theirs("provider/Drivers/AntigravityDriver.ts");
const claudeDriver = theirs("provider/Drivers/ClaudeDriver.ts");
// The upstream module, its stand-in, and the only module it stands in for (all when unset).
const replacements = new Map<string, { readonly by: string; readonly for?: string }>([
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
const replaced = (path: string, importer: string | undefined) => {
  const replacement = replacements.get(path);
  if (
    replacement === undefined ||
    importer === replacement.by ||
    (replacement.for !== undefined && importer !== replacement.for)
  ) {
    return undefined;
  }
  return replacement.by;
};
const isBare = (id: string) =>
  !id.startsWith(".") && !id.startsWith("/") && !id.startsWith("#") && !/^[a-z]+:/.test(id);

export default defineConfig({
  pack: {
    // Upstream packs the Claude history worker beside the server, which its Claude adapter runs
    // as `./claude-history-worker.mjs` next to its own chunk to read and fork a session (a
    // resume, a fork, a rewind).
    entry: {
      bin: NodePath.join(source, "bin.ts"),
      "claude-history-worker": NodePath.join(upstream, "apps/server/src/claude-history-worker.ts"),
    },
    outDir,
    format: "esm",
    platform: "node",
    sourcemap: false,
    clean: true,
    plugins: [
      {
        name: "tern:upstream-resolve",
        async resolveId(id: string, importer: string | undefined, options: object) {
          if (id.startsWith("#upstream/")) {
            const path = NodePath.join(upstream, id.slice("#upstream/".length));
            return replaced(path, importer) ?? path;
          }
          if (id.startsWith(".") && importer !== undefined) {
            const stand = replaced(NodePath.resolve(NodePath.dirname(importer), id), importer);
            if (stand !== undefined) return stand;
          }
          if (isBare(id) && importer?.startsWith(source)) {
            return this.resolve(id, anchor, { ...options, skipSelf: true });
          }
          return null;
        },
      },
      {
        // Upstream's text names its app, in messages a user sees ("… in T3 Code
        // settings") and in prompts a model reads ("this T3 Code thread"). The
        // packed bridge says tern instead. "T3 Code for GitHub" is the name of
        // upstream's GitHub app, which stays as it is. The bridge run from
        // source keeps upstream's text, so the harnesses still compare it.
        name: "tern:app-name",
        transform(code: string, id: string) {
          // The bridge's own MCP server takes upstream's name too ("T3 Code").
          const ours = id.startsWith(`${upstream}/`) || id.startsWith(`${source}/`);
          if (!ours || id.includes("/node_modules/")) return null;
          if (!code.includes("T3 Code")) return null;
          return { code: code.replace(/T3 Code(?! for GitHub)/g, "tern"), map: null };
        },
      },
    ],
    alias: { "jsonc-parser": "jsonc-parser/lib/esm/main.js" },
    deps: {
      alwaysBundle: shouldBundleCliDependency,
      neverBundle: (id: string) => isExternalCliDependency(id),
      onlyBundle: false,
    },
    define: {
      // The baseline the bridge reports in `initialize`, which tern-server checks.
      "process.env.TERN_BRIDGE_BASELINE": JSON.stringify(process.env.TERN_BRIDGE_BASELINE!),
      __T3CODE_BUILD_CHANNEL__: JSON.stringify("latest"),
      __T3CODE_TELEMETRY_CHANNEL__: JSON.stringify("dev"),
      __T3CODE_BUILD_RELAY_URL__: JSON.stringify(""),
      __T3CODE_BUILD_CLERK_PUBLISHABLE_KEY__: JSON.stringify(""),
      __T3CODE_BUILD_CLERK_CLI_OAUTH_CLIENT_ID__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_URL__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_DATASET__: JSON.stringify(""),
      __T3CODE_BUILD_RELAY_CLIENT_OTLP_TRACES_TOKEN__: JSON.stringify(""),
    },
  },
});
