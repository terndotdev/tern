// Records what own mode serves before a user changes anything, from upstream's
// own code at the checkout in TERN_UPSTREAM_DIR:
//
// - settings-defaults.json: the settings `server.getSettings` answers for an
//   empty settings.json, encoded as on the wire. Own mode lays settings.json
//   over them and strips them before it writes the file.
// - keybindings-defaults.json: the keybindings and issues upstream serves
//   when keybindings.json is missing.
// - image-extensions.json: the image file extensions Effect's MIME table
//   gives a type (`Mime.getExtension`), for the types whose extension
//   `inferImageExtension` keeps, and the type it gives `.bin`
//   (`Mime.getType`), which an attachment stored without a known image type
//   is served as.
// - tools-list.json: the served MCP tool schemas from an upstream scratch thread.
//   Set TERN_MCP_RECORD_URL (the scratch loopback /mcp URL) and
//   TERN_MCP_RECORD_TOKEN (that thread's short-lived credential) to record it.
// - rpc-scopes.json: the scope each RPC method requires (`RPC_REQUIRED_SCOPES`),
//   and the `requiredScope` a refusal names for each scope
//   (`authScopeRequiredResponse`), which own mode checks on its sockets.
//
// - settings-secrets.json: the settings fields upstream keeps in its secret
//   store (`secretSettingsFields` of each group `settingsSecrets.ts` maps),
//   which own mode moves there, fills in for the bridge and hides from clients,
//   and the secret provider kinds this build loads.
// - text-generation.json: what `fallbackTextGenerationModelSelection` and
//   `resolveProviderInstanceEnabled` read, for the text generation provider
//   check upstream applies to every settings value it hands out: each fallback
//   driver's default model, the drivers disabled with no config, and the
//   default instances enabled when settings do not list them.
// - model-manifest.json: the model manifest upstream ships
//   (`provider/model-manifest.json`), which the registry starts from before
//   it fetches a newer one.
//
//   TERN_UPSTREAM_DIR=<installed checkout> HOME=<scratch> node \
//     --import ./scripts/upstream-loader.mjs scripts/record-own-baseline.ts <scratch base dir>
//
// Run it again when the baseline moves, in the bump PR.

import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  AntigravitySettings,
  AuthEnvironmentScope,
  ClaudeSettings,
  CloudSpeechCredentials,
  CodexSettings,
  EasDeviceHostConfig,
  ProviderDriverKind,
  ProviderInstanceId,
  SimlockDeviceHostConfig,
  TextGeneratorConfig,
  UsageLimitSourceConfig,
  isUnconfiguredDefaultInstanceEnabled,
  resolveProviderInstanceEnabled,
  secretSettingsFields,
  ServerConfigIssue,
  ResolvedKeybindingsConfig,
  ServerSettings,
  authScopeRequiredResponse,
} from "@t3tools/contracts";
import { acpRegistryClient } from "@t3tools/provider-acp-registry/client";
import { cursorClient } from "@t3tools/provider-cursor/client";
import { grokClient } from "@t3tools/provider-grok/client";
import { kiroClient } from "@t3tools/provider-kiro/client";
import { museClient } from "@t3tools/provider-muse/client";
import { openCodeClient } from "@t3tools/provider-opencode/client";
import { piClient } from "@t3tools/provider-pi/client";
import { fallbackTextGenerationModelSelection } from "@t3tools/shared/serverSettings";
import * as Effect from "effect/Effect";
import * as Mime from "effect/http/Mime";
import * as Layer from "effect/Layer";
import * as Schema from "effect/Schema";

import { RPC_REQUIRED_SCOPES } from "#upstream/apps/server/src/auth/RpcAuthorization.ts";
import * as ServerConfig from "#upstream/apps/server/src/config.ts";
import { SAFE_IMAGE_FILE_EXTENSIONS } from "#upstream/apps/server/src/imageMime.ts";
import bundledModelManifest from "#upstream/apps/server/src/provider/model-manifest.json" with { type: "json" };
import * as Keybindings from "#upstream/apps/server/src/keybindings.ts";
import * as Settings from "#upstream/apps/server/src/serverSettings.ts";
import { BUILT_IN_DRIVERS } from "#upstream/apps/server/src/provider/builtInDrivers.ts";
import { secretProviderDefinitions } from "#upstream/apps/server/src/secrets/secretProviderDefinitions.ts";
import { SOURCE_CONTROL_HOST_SECRET_FIELDS } from "#upstream/apps/server/src/sourceControl/sourceControlHostSecrets.ts";

const baseDir = process.argv[2];
if (!baseDir) throw new Error("pass a scratch base folder");
// Each file sits in the baseline folder of the server crate that reads it.
const crates = NodePath.join(import.meta.dirname, "../crates");
const homes: Record<string, string> = {
  "settings-defaults.json": "server-store/src/baseline",
  "settings-secrets.json": "server-settings-secrets/src/baseline",
  "text-generation.json": "server-store/src/baseline",
  "image-extensions.json": "server-assets/src/baseline",
  "rpc-scopes.json": "server-auth/src/baseline",
  "tools-list.json": "server-agent-tools/fixtures",
  "model-manifest.json": "server-providers/src/baseline",
};
const outFor = (name: string) => NodePath.join(crates, homes[name] ?? "server/src/own/baseline");

const encode = <S extends Schema.Top>(schema: S, value: unknown) =>
  Schema.encodeUnknownSync(Schema.toCodecJson(schema))(value);
const write = (name: string, value: unknown) => {
  NodeFS.mkdirSync(outFor(name), { recursive: true });
  NodeFS.writeFileSync(NodePath.join(outFor(name), name), `${JSON.stringify(value, null, 2)}\n`);
};

const program = Effect.gen(function* () {
  const settingsService = yield* Settings.ServerSettingsService;
  const settings = yield* settingsService.getSettings;
  // A client that knows neither secret references nor HTTP usage sources, as tern.
  const shown = Settings.redactServerSettingsForClient(settings, { secretReferences: false });
  const stored = encode(ServerSettings, settings);
  if (JSON.stringify(encode(ServerSettings, shown)) !== JSON.stringify(stored)) {
    throw new Error("the defaults read differently once redacted; record both");
  }
  // Branches are named for the app, which is tern here, and the skills and hooks the user writes
  // in tern are tern's own.
  write("settings-defaults.json", {
    ...(stored as object),
    branchNamePrefix: "tern",
    customSkills: {},
    customHooks: {},
  });

  const keybindings = yield* Keybindings.Keybindings;
  const state = yield* keybindings.loadConfigState;
  write("keybindings-defaults.json", {
    keybindings: encode(ResolvedKeybindingsConfig, state.keybindings),
    issues: encode(Schema.Array(ServerConfigIssue), state.issues),
  });
});

// Every type Effect's table knows. The table is internal to the package, so it is read beside
// the module that indexes it.
const knownTypes = Object.keys(
  (await import(new URL("./internal/mimeTypes.js", import.meta.resolve("effect/http/Mime")).href))
    .default as Record<string, unknown>,
);
const imageExtensions: Record<string, string> = {};
for (const type of knownTypes.sort()) {
  const extension = Mime.getExtension(type);
  if (extension._tag === "Some" && SAFE_IMAGE_FILE_EXTENSIONS.has(`.${extension.value}`)) {
    imageExtensions[type] = `.${extension.value}`;
  }
}
const bin = Mime.getType("file.bin");
write("image-extensions.json", {
  extensionByType: imageExtensions,
  binType: bin._tag === "Some" ? bin.value : null,
});

const methods: Record<string, string> = {};
for (const method of Object.keys(RPC_REQUIRED_SCOPES).sort()) {
  methods[method] = RPC_REQUIRED_SCOPES[method as keyof typeof RPC_REQUIRED_SCOPES];
}
const refusals: Record<string, string> = {};
for (const scope of AuthEnvironmentScope.literals) {
  refusals[scope] = authScopeRequiredResponse(scope).requiredScope;
}
write("rpc-scopes.json", { methods, requiredScopeOf: refusals });

write("model-manifest.json", bundledModelManifest);

// The groups and fields of `providerSecretFields` and the others in `settingsSecrets.ts`.
write("settings-secrets.json", {
  providerConfig: Object.fromEntries([
    ["codex", secretSettingsFields(CodexSettings)],
    ["claudeAgent", secretSettingsFields(ClaudeSettings)],
    ["antigravity", secretSettingsFields(AntigravitySettings)],
    ...[
      cursorClient,
      grokClient,
      kiroClient,
      museClient,
      openCodeClient,
      piClient,
      acpRegistryClient,
    ].map((definition) => [definition.driverKind, secretSettingsFields(definition.settingsSchema)]),
  ]),
  sourceControlHosts: Object.fromEntries(SOURCE_CONTROL_HOST_SECRET_FIELDS),
  usageLimitSources: secretSettingsFields(UsageLimitSourceConfig),
  textGenerators: secretSettingsFields(TextGeneratorConfig),
  cloudSpeechCredentials: secretSettingsFields(CloudSpeechCredentials),
  easDeviceHosts: secretSettingsFields(EasDeviceHostConfig),
  simlockDeviceHosts: secretSettingsFields(SimlockDeviceHostConfig),
  // Secret provider kinds this build loads; another kind's config never reaches a client.
  secretProviderKinds: secretProviderDefinitions.definitions.map((definition) => String(definition.kind)),
});

// Each driver's default text generation model, read back through the fallback with only that
// driver's default instance enabled; the order of `TEXT_GENERATION_FALLBACK_DRIVERS` is kept.
const drivers = BUILT_IN_DRIVERS.map((driver) => String(driver.driverKind));
const fallbackModels: Array<[string, string]> = [];
for (const driver of drivers) {
  const selection = fallbackTextGenerationModelSelection({}, (instanceId) => instanceId === driver);
  if (selection !== null) fallbackModels.push([driver, selection.model]);
}
const fallbackOrder = fallbackModels
  .map(([driver]) => driver)
  .sort(
    (a, b) =>
      // The fallback tries default instances in its own order: the first enabled one wins.
      (fallbackTextGenerationModelSelection({}, (id) => id === a || id === b)?.instanceId === a
        ? -1
        : 1),
  );
write("text-generation.json", {
  fallbackDrivers: fallbackOrder,
  defaultModels: Object.fromEntries(fallbackModels),
  // Any other driver is enabled without config.
  disabledWithoutConfig: drivers.filter(
    (driver) => !resolveProviderInstanceEnabled({ driver: ProviderDriverKind.make(driver), config: {} }),
  ),
  defaultInstancesEnabled: drivers.filter((driver) =>
    isUnconfiguredDefaultInstanceEnabled(ProviderInstanceId.make(driver)),
  ),
});

await Effect.runPromise(
  program.pipe(
    Effect.provide(
      Layer.mergeAll(Settings.layerTest(), Keybindings.layer).pipe(
        Layer.provideMerge(ServerConfig.layerTest(baseDir, baseDir)),
        Layer.provideMerge(NodeServices.layer),
      ),
    ),
    Effect.scoped,
  ),
);
// A scratch upstream server's own MCP tool registry remains the authority for the
// descriptors, including image-tool annotations and normalized argument schemas.
const mcpUrl = process.env.TERN_MCP_RECORD_URL;
if (mcpUrl !== undefined) {
  const endpoint = new URL(mcpUrl);
  if (endpoint.protocol !== "http:" || !["127.0.0.1", "[::1]"].includes(endpoint.hostname) ||
      endpoint.pathname !== "/mcp" || endpoint.username || endpoint.password) {
    throw new Error("Use an upstream scratch server on the loopback address");
  }
  const token = process.env.TERN_MCP_RECORD_TOKEN;
  if (!token) throw new Error("Set the scratch thread's MCP recording credential");
  const headers = new Headers({
    authorization: `Bearer ${token}`,
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
  });
  const rpc = async (method: string, id?: number, params?: unknown) => {
    const response = await fetch(endpoint, {
      method: "POST", headers, redirect: "error", signal: AbortSignal.timeout(15_000),
      body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
    });
    if (!response.ok) throw new Error(`The scratch MCP server rejected ${method} (${response.status})`);
    const session = response.headers.get("mcp-session-id");
    if (session) headers.set("mcp-session-id", session);
    const body = await response.text();
    if (id === undefined) return undefined;
    const data = response.headers.get("content-type")?.includes("text/event-stream")
      ? body.split("\n").filter((line) => line.startsWith("data:")).at(-1)?.slice(5)
      : body;
    const reply = JSON.parse(data ?? "{}");
    if (!reply.result) throw new Error(`The scratch MCP server did not answer ${method}`);
    return reply.result;
  };
  await rpc("initialize", 1, {
    protocolVersion: "2025-06-18", capabilities: {},
    clientInfo: { name: "tern baseline recorder", version: "1.0" },
  });
  headers.set("mcp-protocol-version", "2025-06-18");
  try {
    await rpc("notifications/initialized");
    const listed = (await rpc("tools/list", 2, {})).tools;
    headers.set("t3-tool-exposure", "deferred-proxy");
    const deferred = (await rpc("tools/list", 3, {})).tools;
    const previous = JSON.parse(NodeFS.readFileSync(NodePath.join(outFor("tools-list.json"), "tools-list.json"), "utf-8"));
    // tern names its own tools `tern_*` where upstream names them `t3_*`.
    const renamed = JSON.parse(JSON.stringify([...listed, ...deferred])
      .replaceAll("T3 Code", "tern")
      .replace(/\bT3\b(?!-)/g, "tern")
      .replace(/\bt3_/g, "tern_"));
    const byName = new Map<string, unknown>(renamed.map((tool: { name: string }) => [tool.name, tool]));
    const tools = previous.map(({ name }: { name: string }) => {
      const tool = byName.get(name);
      if (tool === undefined) throw new Error(`The scratch server does not list ${name}`);
      return tool;
    });
    write("tools-list.json", tools);
  } finally {
    await fetch(endpoint, { method: "DELETE", headers, redirect: "error", signal: AbortSignal.timeout(15_000) });
  }
}

process.stdout.write(`wrote the baselines under ${crates}\n`);
