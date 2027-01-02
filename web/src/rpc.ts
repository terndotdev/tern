import { ConnectionError } from "./auth";
import { Heartbeat } from "./heartbeat";
import type {
	ProtocolMethods,
	shell$SubscribeShellInput,
} from "./protocol/generated";

/** Streams the projects and threads, and says when they are all there. */
export const shellMethod = "orchestration.subscribeShell";
export const fullShell = { requestCompletionMarker: true };

type Method = keyof ProtocolMethods;
type Input<M extends Method> = M extends "orchestration.subscribeShell"
	? shell$SubscribeShellInput
	: ProtocolMethods[M]["input"];
type Result<M extends Method> = ProtocolMethods[M]["result"];

type Pending = {
	item?: (value: unknown) => void;
	finish: (error: RpcError | null, value?: unknown) => void;
};

export class RpcError extends Error {
	constructor(
		readonly kind:
			| "closed"
			| "timeout"
			| "failed"
			| "interrupted"
			| "protocol"
			| "forbidden",
		readonly requiredPermission?: string,
		/** What the server said of it. */
		readonly reason?: string,
	) {
		super(reason ?? kind);
	}
}

export class RpcConnection {
	private nextId = 0;
	private readonly pending = new Map<string, Pending>();

	constructor(private readonly socket: WebSocket) {}

	call<M extends Method>(method: M, input: Input<M>): Promise<Result<M>> {
		return new Promise((resolve, reject) => {
			const request = this.request(method, input, {
				finish(error, value) {
					clearTimeout(timer);
					if (error) reject(error);
					else resolve(value as Result<M>);
				},
			});
			const timer = setTimeout(() => {
				this.interrupt(request);
				reject(new RpcError("timeout"));
			}, 15000);
		});
	}

	subscribe<M extends Method>(
		method: M,
		input: Input<M>,
		item: (result: Result<M>) => void,
		finish: Pending["finish"],
	) {
		try {
			const id = this.request(method, input, {
				item: (value) => item(value as Result<M>),
				finish,
			});
			return () => this.interrupt(id);
		} catch {
			let active = true;
			queueMicrotask(() => {
				if (active) finish(new RpcError("closed"));
			});
			return () => {
				active = false;
			};
		}
	}

	private request(method: Method, input: unknown, pending: Pending) {
		if (this.socket.readyState !== 1) throw new RpcError("closed");
		const id = ++this.nextId;
		this.socket.send(
			JSON.stringify({
				_tag: "Request",
				id,
				tag: method,
				payload: input ?? null,
				headers: [],
			}),
		);
		this.pending.set(String(id), pending);
		return id;
	}

	private interrupt(id: number) {
		if (this.pending.delete(String(id)) && this.socket.readyState === 1) {
			this.socket.send(JSON.stringify({ _tag: "Interrupt", requestId: id }));
		}
	}

	fail(error: RpcError) {
		for (const id of this.pending.keys()) this.finish(id, error);
	}

	/** Handles a frame and returns how many Pongs it held. */
	receive(text: string) {
		let pongs = 0;
		const frame = JSON.parse(text);
		for (const message of Array.isArray(frame) ? frame : [frame]) {
			if (!message || typeof message !== "object")
				throw new RpcError("protocol");
			const id = String(message.requestId);
			switch (message._tag) {
				case "Chunk":
					if (!Array.isArray(message.values)) throw new RpcError("protocol");
					for (const value of message.values)
						this.pending.get(id)?.item?.(value);
					if (this.pending.get(id)?.item && this.socket.readyState === 1) {
						this.socket.send(
							JSON.stringify({ _tag: "Ack", requestId: Number(id) }),
						);
					}
					break;
				case "Exit": {
					const exit = message.exit;
					if (exit?._tag === "Success") this.finish(id, null, exit.value);
					else if (exit?._tag === "Failure" && Array.isArray(exit.cause)) {
						const causes: Array<{
							_tag?: string;
							error?: {
								_tag?: string;
								requiredPermission?: unknown;
								message?: unknown;
							};
						} | null> = exit.cause;
						const tagged = causes.find((cause) => cause?._tag === "Fail");
						const kind =
							tagged?.error?._tag === "EnvironmentAuthorizationError"
								? "forbidden"
								: tagged
									? "failed"
									: causes.some((cause) => cause?._tag === "Interrupt")
										? "interrupted"
										: "protocol";
						const permission = tagged?.error?.requiredPermission;
						const reason = tagged?.error?.message;
						this.finish(
							id,
							new RpcError(
								kind,
								kind === "forbidden" && typeof permission === "string"
									? permission
									: undefined,
								typeof reason === "string" && reason ? reason : undefined,
							),
						);
					} else throw new RpcError("protocol");
					break;
				}
				case "ClientProtocolError":
					if (Array.isArray(message.requestIds)) {
						for (const id of message.requestIds)
							this.finish(String(id), new RpcError("protocol"));
					} else this.fail(new RpcError("protocol"));
					break;
				case "Pong":
					pongs++;
					break;
				case "Defect":
					throw new RpcError("protocol");
			}
		}
		return pongs;
	}

	private finish(id: string, error: RpcError | null, value?: unknown) {
		const request = this.pending.get(id);
		this.pending.delete(id);
		request?.finish(error, value);
	}
}

/** Every browser since the spring of 2023 can. An older one gets the same messages as text. */
const unpacks = typeof DecompressionStream === "function";

/** The text of a message the server compressed (`crates/server/src/own/compression.rs`). */
function unpacked(message: ArrayBuffer) {
	const stream = new Blob([message])
		.stream()
		.pipeThrough(new DecompressionStream("gzip"));
	return new Response(stream).text();
}

type SocketState =
	"connecting" | "offline" | "versionMismatch" | "expiredSession";

/**
 * The least time between two tries when the page wakes or the network returns, so a network
 * that comes and goes stays below the server's limit of 120 tickets a minute.
 */
const wakeGap = 1000;

/**
 * Keeps a socket to the server open until `stop()`. It tries again after a growing wait, or at
 * once when the page becomes visible or the network returns.
 */
export class ReconnectingRpc {
	private readonly lifetime = new AbortController();
	private socket?: WebSocket;
	/** Set while the socket is open. */
	private heartbeat?: Heartbeat;
	/** Set while the next try waits. */
	private retry?: ReturnType<typeof setTimeout>;
	private attempt = 0;
	private triedAt = 0;
	/** The page was hidden, and maybe frozen, since the last try began. */
	private slept = false;

	constructor(
		private readonly url: (signal: AbortSignal) => Promise<URL>,
		private readonly state: (state: SocketState) => void,
		private readonly connected: (
			rpc: RpcConnection,
			restart: () => void,
			ready: () => void,
		) => void,
		private readonly open = (url: URL) => new WebSocket(url),
	) {
		const { signal } = this.lifetime;
		window.addEventListener("online", () => this.wake(), { signal });
		window.addEventListener(
			"pageshow",
			(event) => {
				if (event.persisted) this.wake();
			},
			{ signal },
		);
		document.addEventListener(
			"visibilitychange",
			() => {
				if (document.visibilityState === "visible") this.wake();
				else {
					this.slept = true;
					this.heartbeat?.sleep();
				}
			},
			{ signal },
		);
		void this.connect();
	}

	stop() {
		const socket = this.socket;
		this.lifetime.abort();
		clearTimeout(this.retry);
		socket?.close();
	}

	retryNow() {
		if (this.retry === undefined || this.lifetime.signal.aborted) return;
		clearTimeout(this.retry);
		this.retry = undefined;
		void this.connect();
	}

	/**
	 * Ends the wait for the next try, or asks an open socket whether it still answers. A try
	 * that is under way goes on, so events that come together do no more than one.
	 */
	private wake() {
		if (this.retry === undefined) {
			this.heartbeat?.probe();
			return;
		}
		const wait = this.triedAt + wakeGap - Date.now();
		if (wait <= 0) this.retryNow();
		// The clock may have been set back, so the gap is also the longest wait.
		else this.retryAfter(Math.min(wait, wakeGap));
	}

	private async connect() {
		const signal = this.lifetime.signal;
		this.triedAt = Date.now();
		this.slept = false;
		this.state("connecting");
		try {
			const url = await this.url(signal);
			if (signal.aborted) return;
			// A server that does not know this sends text alone.
			if (unpacks) url.searchParams.set("compression", "gzip");
			this.watch(this.open(url));
		} catch (error) {
			if (signal.aborted) return;
			const issue = error instanceof ConnectionError && error.issue;
			if (issue === "versionMismatch" || issue === "expiredSession")
				this.state(issue);
			else this.reconnect();
		}
	}

	private watch(socket: WebSocket) {
		this.socket = socket;
		const rpc = new RpcConnection(socket);
		let closed = false;
		const openTimeout = setTimeout(disconnect, 10000);
		const onClose = () => {
			if (closed) return;
			closed = true;
			clearTimeout(openTimeout);
			this.heartbeat?.stop();
			this.heartbeat = undefined;
			this.lifetime.signal.removeEventListener("abort", onClose);
			this.socket = undefined;
			rpc.fail(new RpcError("closed"));
			if (!this.lifetime.signal.aborted) this.reconnect();
		};
		function disconnect() {
			onClose();
			socket.close();
		}
		this.lifetime.signal.addEventListener("abort", onClose, { once: true });
		socket.onclose = onClose;
		socket.onerror = disconnect;
		socket.onopen = () => {
			if (closed) return;
			clearTimeout(openTimeout);
			const heartbeat = new Heartbeat(socket, disconnect);
			this.heartbeat = heartbeat;
			try {
				this.connected(rpc, disconnect, () => {
					this.attempt = 0;
					heartbeat.loaded = true;
				});
			} catch {
				disconnect();
			}
		};
		const take = (text: string) => {
			if (closed) return;
			try {
				this.heartbeat?.heard(rpc.receive(text));
			} catch {
				disconnect();
			}
		};
		/** Set while a message is unpacked. What came after it waits, so the order stays. */
		let unpacking: Promise<void> | undefined;
		socket.binaryType = "arraybuffer";
		socket.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
			if (closed) return;
			if (typeof data === "string" && !unpacking) return take(data);
			const last = Promise.resolve(unpacking)
				.then(() => (typeof data === "string" ? data : unpacked(data)))
				.then(take, disconnect)
				.then(() => {
					if (unpacking === last) unpacking = undefined;
				});
			unpacking = last;
		};
	}

	private reconnect() {
		this.retryAfter(Math.min(15000, 500 * 2 ** this.attempt++));
		this.state("offline");
		// The sleep alone may have cut the connection, and the person is back and waits for it.
		if (this.slept && document.visibilityState === "visible") this.wake();
	}

	private retryAfter(delay: number) {
		clearTimeout(this.retry);
		this.retry = setTimeout(() => this.retryNow(), delay);
	}
}
