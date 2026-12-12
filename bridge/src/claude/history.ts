// Claude Code's session files, read and forked with the SDK's own functions.
//
// The SDK finds the files from `CLAUDE_CONFIG_DIR` in `process.env`. A Claude instance with a home
// of its own names another folder, so its calls run in a child of this program with that folder
// set, and concurrent instances never share one environment.
import * as NodeChildProcess from "node:child_process";
import * as NodeOs from "node:os";
import * as NodePath from "node:path";
import { ErrorCode, RpcError } from "../protocol.ts";
import { loadSdk } from "./sdk.ts";

/** The command that runs one call in a child (`bin.ts`). */
export const HISTORY_COMMAND = "claude-history";
// A history read has no size limit, so only a stuck child is stopped.
const HISTORY_TIMEOUT_MS = 30_000;

export interface HistoryParams {
  readonly sessionId: string;
  readonly dir?: string;
  readonly upToMessageId?: string;
  readonly agentId?: string;
  readonly limit?: number;
  /** The Claude home the session lives in, when it is not this program's. */
  readonly configDir?: string;
}

export type HistoryMethod = "messages" | "fork" | "subagentMessages";

function ownConfigDir(): string {
  return NodePath.resolve(
    process.env.CLAUDE_CONFIG_DIR ?? NodePath.join(NodeOs.homedir(), ".claude"),
  );
}

/** Runs one call here. */
export async function runHistory(method: HistoryMethod, params: HistoryParams): Promise<unknown> {
  const { forkSession, getSessionMessages, getSubagentMessages } = await loadSdk();
  const dirOption = params.dir === undefined ? {} : { dir: params.dir };
  switch (method) {
    case "messages":
      return await getSessionMessages(params.sessionId, dirOption);
    case "fork": {
      const forked = await forkSession(params.sessionId, {
        ...dirOption,
        ...(params.upToMessageId === undefined ? {} : { upToMessageId: params.upToMessageId }),
      });
      // The SDK gives the copied messages new ids, so the fork's head is read before its first
      // run appends to it.
      const headMessageId = await getSessionMessages(forked.sessionId, dirOption)
        .then((messages) => messages.at(-1)?.uuid)
        .catch(() => undefined);
      return headMessageId === undefined ? forked : { ...forked, headMessageId };
    }
    case "subagentMessages": {
      if (params.agentId === undefined) {
        throw new RpcError(ErrorCode.invalidParams, "agentId is required");
      }
      return await getSubagentMessages(params.sessionId, params.agentId, {
        ...dirOption,
        ...(params.limit === undefined ? {} : { limit: params.limit }),
      });
    }
  }
}

/** Runs one call here, or in a child when the session is in another Claude home. */
export async function history(method: HistoryMethod, params: HistoryParams): Promise<unknown> {
  if (typeof params.sessionId !== "string" || params.sessionId === "") {
    throw new RpcError(ErrorCode.invalidParams, "sessionId is required");
  }
  if (params.configDir === undefined || NodePath.resolve(params.configDir) === ownConfigDir()) {
    return await runHistory(method, params);
  }
  // The child finds the SDK as this program does; a missing one is said here, as itself.
  await loadSdk();
  return await new Promise((resolve, reject) => {
    const child = NodeChildProcess.execFile(
      process.execPath,
      [...process.execArgv, process.argv[1]!, HISTORY_COMMAND, method, JSON.stringify(params)],
      {
        env: { ...process.env, CLAUDE_CONFIG_DIR: params.configDir },
        maxBuffer: Number.POSITIVE_INFINITY,
        timeout: HISTORY_TIMEOUT_MS,
      },
      (error, stdout, stderr) => {
        if (error !== null) {
          reject(
            new RpcError(
              ErrorCode.failed,
              stderr.trim() || `Claude's session history could not be read: ${error.message}`,
            ),
          );
          return;
        }
        try {
          resolve(JSON.parse(stdout));
        } catch {
          reject(new RpcError(ErrorCode.failed, "Claude's session history came back unreadable."));
        }
      },
    );
    child.stdin?.end();
  });
}

/** The child's side: `claude-history <method> <params>`, answering on stdout. */
export async function runHistoryCommand(args: ReadonlyArray<string>): Promise<void> {
  const [method, rawParams] = args;
  if (method !== "messages" && method !== "fork" && method !== "subagentMessages") {
    process.stderr.write(`unknown Claude history call ${method}\n`);
    process.exit(2);
  }
  const { configDir: _home, ...params } = JSON.parse(rawParams ?? "{}") as HistoryParams;
  try {
    const result = await runHistory(method, params);
    process.stdout.write(JSON.stringify(result ?? null));
  } catch (cause) {
    process.stderr.write(`${cause instanceof Error ? cause.message : String(cause)}\n`);
    process.exit(1);
  }
}
