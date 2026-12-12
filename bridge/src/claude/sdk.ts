// Where this program finds `@anthropic-ai/claude-agent-sdk`. tern does not ship the SDK: tern-server
// downloads it into a folder of its own when the person installs it, and names that folder in
// `TERN_CLAUDE_SDK`. Without it, the SDK is looked for in `node_modules`, where a source checkout
// has it. It is loaded on first use, so the program starts and answers without it, and an SDK
// installed while it runs is found by the next call.
import * as NodeFs from "node:fs/promises";
import { createRequire } from "node:module";
import * as NodePath from "node:path";
import { pathToFileURL } from "node:url";

import { ErrorCode, RpcError } from "../protocol.ts";

export type Sdk = typeof import("@anthropic-ai/claude-agent-sdk");

const PACKAGE = "@anthropic-ai/claude-agent-sdk";
/** The variable naming the SDK's package folder tern-server installed. */
export const SDK_FOLDER_VARIABLE = "TERN_CLAUDE_SDK";
/** What a call that needs the SDK answers while it is not installed. */
export const SDK_MISSING_MESSAGE =
  "The Claude Agent SDK is not installed. Install it from Claude Code in tern's settings.";

/** Where the SDK came from: tern-server's install, or `node_modules` beside this program. */
export type SdkSource = "installed" | "local";

/** The SDK's package folder and where it came from, or `undefined` when neither place has it. */
async function packageFolder(): Promise<{ folder: string; source: SdkSource } | undefined> {
  const installed = process.env[SDK_FOLDER_VARIABLE];
  if (installed !== undefined && installed !== "") {
    const folder = NodePath.resolve(installed);
    if (await exists(NodePath.join(folder, "package.json"))) return { folder, source: "installed" };
  }
  try {
    // `import.meta.resolve` needs Node 20.6, so the entry is found as `require` finds it.
    const entry = createRequire(import.meta.url).resolve(PACKAGE);
    return { folder: NodePath.dirname(entry), source: "local" };
  } catch {
    return undefined;
  }
}

async function exists(path: string): Promise<boolean> {
  try {
    await NodeFs.access(path);
    return true;
  } catch {
    return false;
  }
}

async function importSdk(): Promise<Sdk> {
  const found = await packageFolder();
  if (found === undefined) {
    throw new RpcError(ErrorCode.sdkMissing, SDK_MISSING_MESSAGE);
  }
  const { folder } = found;
  const manifest = await readManifest(folder);
  const entry = typeof manifest?.main === "string" ? manifest.main : "sdk.mjs";
  try {
    return (await import(pathToFileURL(NodePath.join(folder, entry)).href)) as Sdk;
  } catch (cause) {
    throw new RpcError(
      ErrorCode.failed,
      `The Claude Agent SDK in ${folder} could not be loaded: ${cause instanceof Error ? cause.message : String(cause)}. Reinstall it from Claude Code in tern's settings.`,
    );
  }
}

async function readManifest(
  folder: string,
): Promise<{ readonly version?: unknown; readonly main?: unknown } | undefined> {
  try {
    return JSON.parse(await NodeFs.readFile(NodePath.join(folder, "package.json"), "utf8")) as {
      readonly version?: unknown;
      readonly main?: unknown;
    };
  } catch {
    return undefined;
  }
}

let loading: Promise<Sdk> | undefined;

/** The SDK, loaded once. A failed load is tried again on the next call. */
export function loadSdk(): Promise<Sdk> {
  loading ??= importSdk().catch((cause: unknown) => {
    loading = undefined;
    throw cause;
  });
  return loading;
}

/** The version of the SDK this program would load and where it is, each `null` when it has
 * none. */
export async function sdkInfo(): Promise<{
  readonly sdkVersion: string | null;
  readonly sdkSource: SdkSource | null;
}> {
  const none = { sdkVersion: null, sdkSource: null };
  const found = await packageFolder();
  if (found === undefined) return none;
  const version = (await readManifest(found.folder))?.version;
  return typeof version === "string" ? { sdkVersion: version, sdkSource: found.source } : none;
}
