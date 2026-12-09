// JSON-RPC 2.0, one message per line, on stdin and stdout, with requests in
// both directions. The Rust side is `crates/server-bridge`; keep the two
// in step and bump PROTOCOL_VERSION in both with any change to a method.

import * as Readline from "node:readline";

export const PROTOCOL_VERSION = 24;

export const ErrorCode = {
  methodNotFound: -32601,
  invalidParams: -32602,
  internal: -32603,
  cancelled: -32800,
  /** The method ran and failed; `data` holds the failure. */
  failed: -32000,
  /** The session runtime has no such operation. */
  unsupported: -32001,
} as const;

export const CANCEL = "$/cancelRequest";

export class RpcError extends Error {
  readonly code: number;
  readonly data: unknown;

  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.code = code;
    this.data = data;
  }

  toJSON() {
    return {
      code: this.code,
      message: this.message,
      ...(this.data === undefined ? {} : { data: this.data }),
    };
  }
}

type Id = number | string;

export type RequestHandler = (
  method: string,
  params: unknown,
  signal: AbortSignal,
) => Promise<unknown>;

export type NotificationHandler = (method: string, params: unknown) => void;

interface Waiter {
  readonly resolve: (value: unknown) => void;
  readonly reject: (error: unknown) => void;
}

/** One connection. Requests this side sends get numeric ids. */
export class Peer {
  private readonly output: NodeJS.WritableStream;
  private readonly onRequest: RequestHandler;
  private readonly onNotification: NotificationHandler;
  private readonly waiting = new Map<Id, Waiter>();
  private readonly running = new Map<string, AbortController>();
  private nextId = 1;
  private closed = false;
  readonly done: Promise<void>;

  constructor(input: {
    readonly input: NodeJS.ReadableStream;
    readonly output: NodeJS.WritableStream;
    readonly onRequest: RequestHandler;
    readonly onNotification: NotificationHandler;
  }) {
    this.output = input.output;
    this.onRequest = input.onRequest;
    this.onNotification = input.onNotification;
    const lines = Readline.createInterface({ input: input.input, crlfDelay: Infinity });
    lines.on("line", (line) => this.read(line));
    this.done = new Promise((resolve) => {
      lines.on("close", () => {
        this.closed = true;
        for (const waiter of this.waiting.values()) {
          waiter.reject(new RpcError(ErrorCode.internal, "the connection closed"));
        }
        this.waiting.clear();
        for (const controller of this.running.values()) controller.abort();
        this.running.clear();
        resolve();
      });
    });
  }

  request(method: string, params: unknown, signal?: AbortSignal): Promise<unknown> {
    if (this.closed) return Promise.reject(new RpcError(ErrorCode.internal, "the connection closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve, reject });
      signal?.addEventListener(
        "abort",
        () => {
          if (this.waiting.delete(id)) {
            this.notify(CANCEL, { id });
            reject(new RpcError(ErrorCode.cancelled, "cancelled"));
          }
        },
        { once: true },
      );
      this.write({ jsonrpc: "2.0", id, method, params });
    });
  }

  notify(method: string, params: unknown): void {
    if (this.closed) return;
    this.write({ jsonrpc: "2.0", method, params });
  }

  private write(message: object): void {
    // JSON.stringify escapes newlines inside strings, so a message is one line.
    this.output.write(`${JSON.stringify(message)}\n`);
  }

  private answer(id: Id, outcome: { result: unknown } | { error: RpcError }): void {
    if (this.closed) return;
    if ("error" in outcome) {
      this.write({ jsonrpc: "2.0", id, error: outcome.error.toJSON() });
    } else {
      this.write({ jsonrpc: "2.0", id, result: outcome.result ?? null });
    }
  }

  private read(line: string): void {
    if (line.trim() === "") return;
    let message: {
      readonly jsonrpc?: unknown;
      readonly id?: Id;
      readonly method?: string;
      readonly params?: unknown;
      readonly result?: unknown;
      readonly error?: { readonly code: number; readonly message: string; readonly data?: unknown };
    };
    try {
      message = JSON.parse(line);
    } catch {
      process.stderr.write("tern-server wrote a line that is not JSON\n");
      return;
    }
    if (message.method === undefined) {
      if (message.id === undefined) return;
      const waiter = this.waiting.get(message.id);
      if (waiter === undefined) return;
      this.waiting.delete(message.id);
      if (message.error !== undefined) {
        waiter.reject(new RpcError(message.error.code, message.error.message, message.error.data));
      } else {
        waiter.resolve(message.result);
      }
      return;
    }
    if (message.id === undefined) {
      if (message.method === CANCEL) {
        const id = (message.params as { readonly id?: Id } | undefined)?.id;
        if (id === undefined) return;
        const controller = this.running.get(JSON.stringify(id));
        if (controller === undefined) return;
        this.running.delete(JSON.stringify(id));
        controller.abort();
        this.answer(id, { error: new RpcError(ErrorCode.cancelled, "cancelled") });
        return;
      }
      this.onNotification(message.method, message.params);
      return;
    }
    const id = message.id;
    const key = JSON.stringify(id);
    const controller = new AbortController();
    this.running.set(key, controller);
    this.onRequest(message.method, message.params, controller.signal).then(
      (result) => {
        if (this.running.get(key) !== controller) return;
        this.running.delete(key);
        this.answer(id, { result });
      },
      (error: unknown) => {
        if (this.running.get(key) !== controller) return;
        this.running.delete(key);
        this.answer(id, {
          error:
            error instanceof RpcError
              ? error
              : new RpcError(ErrorCode.internal, error instanceof Error ? error.message : String(error)),
        });
      },
    );
  }
}
