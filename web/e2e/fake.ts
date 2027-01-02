import { readFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";
import {
	test as base,
	expect,
	type Page,
	type WebSocketRoute,
} from "@playwright/test";
import {
	type command$Command,
	ORCHESTRATION_PROTOCOL_VERSION,
	type shell$ShellSnapshot,
	type shell$ThreadShell,
	type thread$ThreadStreamItem,
} from "../src/protocol/generated";

type Frames<T> = { values: T[] }[];

/** The frames of a real server (crates/protocol/tests/fixtures). */
function recorded<T>(name: string): Frames<T> {
	const file = join(
		import.meta.dirname,
		"../../crates/protocol/tests/fixtures",
		name,
	);
	return readFileSync(file, "utf8")
		.trim()
		.split("\n")
		.map((line) => JSON.parse(line));
}

const shell = recorded<{ snapshot: shell$ShellSnapshot }>(
	"shell-stream.jsonl",
)[0].values[0].snapshot;
const stream = recorded<thread$ThreadStreamItem>("thread-stream.jsonl");

/** Where in the recording the agent has asked to change a file, and where it is done. */
const quiet = 0;
const asks = 20;
const done = 39;

type Snapshot = Extract<thread$ThreadStreamItem, { projection: unknown }>;
type Item = Snapshot["projection"]["turnItems"][number];

/** The agents of this server, by which a thread has the mark of its own. */
const providers = [
	{ instanceId: "codex", driver: "codex" },
	{ instanceId: "claudeAgent", driver: "claudeAgent" },
].map((agent) => ({
	...agent,
	enabled: true,
	installed: true,
	status: "ready",
	models: [],
}));

export const code = "ABCD-EFGH";
export const session = "tern.web.session";

/** A made-up tern-server, as the page sees one: a thread that waits for an approval, and two more. */
export class FakeServer {
	/** What the client told it to do. */
	readonly commands: command$Command[] = [];
	/** The threads it said that the user saw. */
	readonly seen: string[] = [];
	/** The tokens that were signed out. */
	readonly ended: string[] = [];
	private readonly sockets = new Set<WebSocketRoute>();
	private reachable = true;
	private step = asks;
	private sequence = 1000;
	private readonly replies: Item[] = [];
	readonly thread = (stream[asks].values[0] as Snapshot).projection.thread.id;

	constructor(private readonly page: Page) {}

	async start() {
		const { page } = this;
		await page.route(/\/(\.well-known|oauth|api)\//, (route) => {
			if (!this.reachable) return route.abort();
			const request = route.request();
			switch (new URL(request.url()).pathname) {
				case "/.well-known/tern/environment":
					return route.fulfill({
						json: {
							environmentId: "fake",
							orchestrationProtocolVersion: ORCHESTRATION_PROTOCOL_VERSION,
						},
					});
				case "/oauth/token": {
					const given = new URLSearchParams(request.postData() ?? "");
					if (given.get("subject_token") !== code)
						return route.fulfill({ status: 401 });
					return route.fulfill({
						json: {
							token_type: "Bearer",
							access_token: "paired",
							scope: "orchestration:read orchestration:operate",
						},
					});
				}
				case "/api/auth/websocket-ticket/rpc":
					if (this.ended.length) return route.fulfill({ status: 401 });
					return route.fulfill({ json: { ticket: "ticket" } });
				case "/api/auth/session/revoke":
					this.ended.push(request.headers().authorization);
					return route.fulfill({ status: 204 });
				default:
					return route.fulfill({ status: 404 });
			}
		});
		await page.routeWebSocket(/\/ws\?/, (socket) => {
			if (!this.reachable) return void socket.close();
			this.sockets.add(socket);
			socket.onClose(() => this.sockets.delete(socket));
			socket.onMessage((message) => this.answer(socket, String(message)));
		});
	}

	/** Whether it compresses what it sends of a stream, as tern-server does with a long list. */
	compresses = false;
	/** How many messages it compressed. */
	compressed = 0;

	/** The server goes away, as a computer that sleeps or a network that is lost. */
	async goAway() {
		this.reachable = false;
		for (const socket of this.sockets) await socket.close({ code: 1001 });
		this.sockets.clear();
	}

	/** Puts the thread before its first message, for [work] to go on from. */
	rest() {
		this.step = quiet;
	}

	/** The agent takes up the message and works until it asks. */
	work() {
		this.step = asks;
		this.tell(stream.slice(quiet + 2, asks));
	}

	/** What the agent asked is settled, and it works to its end. */
	finish() {
		this.step = done;
		this.tell(stream.slice(asks + 2, done));
	}

	private tell(frames: Frames<thread$ThreadStreamItem>) {
		this.tellThread(
			frames
				.flatMap(({ values }) => values)
				.map((item) => ({ ...item, sequence: ++this.sequence })),
		);
	}

	/** The next `times` that the page asks the desktop's rules for something end in a panic. */
	async breakRules(times: number) {
		await this.page.evaluate((times) => {
			Object.assign(window, { breaks: times });
		}, times);
	}

	comeBack() {
		this.reachable = true;
	}

	/** Puts the page where a browser is that paired before. */
	async pairedBefore() {
		await this.page.addInitScript(
			([key, value]) => {
				// Not again after the page signed out and loaded anew.
				if (sessionStorage.getItem(key)) return;
				sessionStorage.setItem(key, "set");
				localStorage.setItem(key, value);
			},
			[session, JSON.stringify({ token: "paired", canOperate: true })],
		);
	}

	private answer(socket: WebSocketRoute, message: string) {
		const request = JSON.parse(message);
		const requestId = String(request.id);
		const send = (values: unknown[]) => {
			const text = JSON.stringify({ _tag: "Chunk", requestId, values });
			const asked = new URL(socket.url()).searchParams.get("compression");
			const large = request.tag !== "subscribeServerConfig";
			if (large && this.compresses && asked === "gzip") {
				this.compressed++;
				socket.send(gzipSync(text));
			} else socket.send(text);
		};
		if (request._tag === "Ping") {
			socket.send(JSON.stringify({ _tag: "Pong" }));
		} else if (request._tag === "Request") {
			switch (request.tag) {
				case "orchestration.subscribeShell":
					this.tellShell = send;
					send([
						{
							kind: "snapshot",
							snapshot: { ...shell, threads: this.threads() },
						},
						{ kind: "synchronized" },
					]);
					break;
				case "subscribeServerConfig":
					send([{ type: "snapshot", config: { providers } }]);
					break;
				case "orchestration.subscribeThread":
					this.tellThread = send;
					send([this.snapshot(), { kind: "synchronized" }]);
					break;
				case "orchestration.dispatchCommand":
					this.obey(request.payload);
					socket.send(
						JSON.stringify({
							_tag: "Exit",
							requestId,
							exit: { _tag: "Success", value: { sequence: this.sequence } },
						}),
					);
					break;
			}
		}
	}

	private tellShell: (values: unknown[]) => void = () => {};
	private tellThread: (values: unknown[]) => void = () => {};

	private threads(): shell$ThreadShell[] {
		const [first, second] = shell.threads;
		return [
			{
				...first,
				id: this.thread,
				title: "Replay showcase",
				status: this.step === asks ? "waiting" : "completed",
				pendingRuntimeRequest:
					this.step === asks
						? { id: "asks", kind: "file-change", createdAt: first.createdAt }
						: null,
			} as shell$ThreadShell,
			// An agent started this one, so its id has characters an address has to escape.
			{ ...first, id: "mcp:launch:0a1b", title: "Started by an agent" },
			second,
		];
	}

	private snapshot(): Snapshot {
		const snapshot = structuredClone(stream[this.step].values[0] as Snapshot);
		// The agent in the recording offers only yes and no. Others offer more.
		for (const { item } of snapshot.projection.visibleTurnItems) {
			if (item.type === "approval_request" && "requestId" in item)
				item.options = [
					{ decision: "decline", label: "Decline" },
					{ decision: "accept", label: "Approve" },
					{ decision: "acceptForSession", label: "Always allow this session" },
				];
		}
		for (const item of this.replies) {
			snapshot.projection.turnItems.push(item);
			snapshot.projection.visibleTurnItems.push({
				sourceThreadId: item.threadId,
				sourceItemId: item.id,
				position: item.ordinal,
				item,
				visibility: "local",
			});
		}
		return { ...snapshot, snapshotSequence: this.sequence };
	}

	private obey(command: command$Command) {
		if (command.type === "thread.visit") {
			this.seen.push(command.threadId);
			return;
		}
		this.commands.push(command);
		if (command.type === "runtime-request.respond") {
			this.finish();
		} else if (command.type === "message.dispatch" && "text" in command) {
			const first = (stream[asks].values[0] as Snapshot).projection
				.turnItems[0];
			const reply = {
				...first,
				id: `reply-${this.replies.length}`,
				ordinal: 9_000_000 + this.replies.length,
				text: command.text,
			} as Item;
			this.replies.push(reply);
			this.tellThread([
				{
					kind: "event",
					sequence: ++this.sequence,
					event: {
						threadId: this.thread,
						type: "turn-item.updated",
						payload: reply,
					},
				},
			]);
		}
		this.tellShell([
			{
				kind: "thread.updated",
				sequence: ++this.sequence,
				location: "active",
				thread: this.threads()[0],
			},
		]);
	}
}

/** A page with a [FakeServer], which may break neither the security policy nor itself. */
export const test = base.extend<{ server: FakeServer; refusals: string[] }>({
	refusals: [
		async ({ page }, use, info) => {
			const refusals: string[] = [];
			await page.exposeFunction("refused", (what: string) => {
				refusals.push(what);
			});
			await page.addInitScript(() => {
				document.addEventListener("securitypolicyviolation", (event) => {
					const { refused } = window as unknown as {
						refused: (what: string) => void;
					};
					refused(
						`${event.effectiveDirective}: ${event.sample || event.blockedURI}`,
					);
				});
			});
			// Has the module trap as `breakRules` says, as it does after a panic.
			await page.addInitScript(() => {
				const state = window as unknown as { breaks?: number };
				const load = WebAssembly.instantiateStreaming;
				WebAssembly.instantiateStreaming = async (source, imports) => {
					const { instance, module } = await load(source, imports);
					const calls = Object.entries(instance.exports).map(([name, call]) => [
						name,
						typeof call === "function" && /^desk_[a-z]+$/.test(name)
							? (...given: unknown[]) => {
									if (!state.breaks) return call(...given);
									state.breaks--;
									throw new WebAssembly.RuntimeError("unreachable");
								}
							: call,
					]);
					return { instance: { exports: Object.fromEntries(calls) }, module };
				};
			});
			page.on("pageerror", (error) => refusals.push(String(error)));
			await use(refusals);
			// A test that failed has a screenshot by now, for which Playwright adds a style to
			// WebKit that the policy refuses.
			if (info.status !== info.expectedStatus) return;
			expect(refusals, "the page asked for nothing it may not").toEqual([]);
		},
		{ auto: true },
	],
	server: async ({ page }, use) => {
		const server = new FakeServer(page);
		await server.start();
		await use(server);
	},
});

export { expect };
