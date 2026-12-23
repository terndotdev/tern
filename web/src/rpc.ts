import { ConnectionError } from "./auth";
import type {
	ProtocolMethods,
	shell$SubscribeShellInput,
} from "./protocol/generated";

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
	) {
		super(kind);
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

	receive(text: string) {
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
							error?: { _tag?: string; requiredPermission?: unknown };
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
						this.finish(
							id,
							new RpcError(
								kind,
								kind === "forbidden" && typeof permission === "string"
									? permission
									: undefined,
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
				case "Defect":
					throw new RpcError("protocol");
			}
		}
	}

	private finish(id: string, error: RpcError | null, value?: unknown) {
		const request = this.pending.get(id);
		this.pending.delete(id);
		request?.finish(error, value);
	}
}

type SocketState =
	"connecting" | "offline" | "versionMismatch" | "expiredSession";

export class ReconnectingRpc {
	private readonly lifetime = new AbortController();
	private socket?: WebSocket;
	private retry?: ReturnType<typeof setTimeout>;
	private attempt = 0;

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

	private async connect() {
		const signal = this.lifetime.signal;
		this.state("connecting");
		try {
			const url = await this.url(signal);
			if (signal.aborted) return;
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
		let lastResponse = Date.now();
		let closed = false;
		const openTimeout = setTimeout(disconnect, 10000);
		const heartbeat = setInterval(() => {
			if (Date.now() - lastResponse > 35000) disconnect();
			else if (socket.readyState === 1) socket.send('{"_tag":"Ping"}');
		}, 10000);
		const onClose = () => {
			if (closed) return;
			closed = true;
			clearTimeout(openTimeout);
			clearInterval(heartbeat);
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
			lastResponse = Date.now();
			try {
				this.connected(rpc, disconnect, () => {
					this.attempt = 0;
				});
			} catch {
				disconnect();
			}
		};
		socket.onmessage = (event) => {
			if (closed) return;
			try {
				if (typeof event.data !== "string") throw new RpcError("protocol");
				rpc.receive(event.data);
				lastResponse = Date.now();
			} catch {
				disconnect();
			}
		};
	}

	private reconnect() {
		const delay = Math.min(15000, 500 * 2 ** this.attempt++);
		this.retry = setTimeout(() => {
			this.retry = undefined;
			void this.connect();
		}, delay);
		this.state("offline");
	}
}
