import { useSyncExternalStore } from "react";
import {
	ConnectionError,
	earlierRows,
	endSession,
	pair,
	sessionKey,
	socketUrl,
	takePairingCode,
} from "./auth";
import { allowShellCache, forgetShellCache } from "./pwa";
import {
	fullShell,
	ReconnectingRpc,
	type RpcConnection,
	RpcError,
	shellMethod,
} from "./rpc";
import { broken, type Carries, Desk } from "./state/desk";
import type { wire$Failure as Failure } from "./state/generated";

function readSession() {
	try {
		const stored = localStorage.getItem(sessionKey);
		if (stored?.startsWith("{")) {
			const saved = JSON.parse(stored);
			return {
				stored,
				token: typeof saved?.token === "string" ? saved.token : null,
				canOperate: saved?.canOperate === true,
				error: null,
			};
		}
		// Older builds stored only a token and requested read access.
		return { stored, token: stored, canOperate: false, error: null };
	} catch {
		return {
			stored: null,
			token: null,
			canOperate: false,
			error: "storageUnavailable" as const,
		};
	}
}

/**
 * Forgets the session in this browser at once, and has the server end it. Nothing waits for
 * the server or reads its answer, so a late one cannot touch a session paired meanwhile.
 */
export function forgetSession(token: string | null) {
	if (token) void endSession(token);
	forgetShellCache();
	localStorage.removeItem(sessionKey);
}

/** Has the server end a session it granted but this browser did not keep. */
function endUnused(token: string) {
	if (readSession().token !== token) void endSession(token);
}

/**
 * Trades `code` for a session and stores it. The server is then asked to end the session it
 * replaces, which nobody could sign out of any more. Null when `signal` ended the pairing or
 * another tab changed the stored session meanwhile: that one stays, and the new one is ended.
 */
export async function pairAnew(code: string, signal: AbortSignal) {
	const previous = readSession();
	if (previous.error) throw new ConnectionError(previous.error);
	const grant = await pair(code, signal);
	const stored = JSON.stringify(grant);
	try {
		// Another tab may have signed out before its storage event reaches us.
		if (
			signal.aborted ||
			localStorage.getItem(sessionKey) !== previous.stored
		) {
			endUnused(grant.token);
			return null;
		}
		localStorage.setItem(sessionKey, stored);
		allowShellCache();
	} catch {
		endUnused(grant.token);
		throw new ConnectionError("storageUnavailable");
	}
	if (previous.token && previous.token !== grant.token)
		void endSession(previous.token);
	return { ...grant, stored, error: null };
}

const foldedKey = "tern.web.folded";

/** The groups that the user folded in this browser, or none where it keeps nothing. */
function readFolded(): string[] {
	try {
		const folded: unknown = JSON.parse(localStorage.getItem(foldedKey) ?? "[]");
		return Array.isArray(folded)
			? folded.filter((group) => typeof group === "string")
			: [];
	} catch {
		return [];
	}
}

/** What a call that failed leaves known. */
function failureOf(error: unknown): Failure {
	if (!(error instanceof RpcError))
		return { kind: "refused", reason: String(error) };
	switch (error.kind) {
		case "closed":
		case "timeout":
		case "interrupted":
			return { kind: "lost" };
		case "forbidden":
			return { kind: "forbidden" };
		default:
			return { kind: "refused", reason: error.message };
	}
}

/** An open socket, and how whoever follows the server over it has it begin anew or stay. */
type Line = { rpc: RpcConnection; restart: () => void; ready: () => void };

/** The session with the server, as the page goes by it. */
type Held = {
	signedIn: boolean;
	token: string | null;
	canOperate: boolean;
	/** Once the connection is there. The link says when the threads are too. */
	rpc?: RpcConnection;
};

const signedOut: Held = { signedIn: false, token: null, canOperate: false };

/**
 * Pairs the browser with the server, keeps the connection to it and hands the state what comes
 * over it. What shows of that, the state says (`Desk.view`).
 */
export class Session {
	readonly desk: Desk;
	private held = signedOut;
	private stored: string | null = null;
	private exchange?: AbortController;
	/** Ends what is fetched with the session as that ends. */
	private leaves = new AbortController();
	private client?: ReconnectingRpc;
	private line?: Line;
	private streams: (() => void)[] = [];
	/** What the state has the page follow, by the numbers it gave. */
	private readonly followed = new Map<number, () => void>();
	private readonly listeners = new Set<() => void>();

	constructor(korean: boolean) {
		const carries: Carries = {
			call: (call, answer) => {
				// A session that may only read cannot even say what the user saw.
				const may =
					this.held.canOperate ||
					call.method !== "orchestration.dispatchCommand";
				const asked =
					may &&
					this.line?.rpc
						// The state names the method and writes what it takes, and reads its result.
						.call(
							call.method as "orchestration.searchThreads",
							call.input as never,
						);
				if (!asked) answer({ failure: { kind: may ? "lost" : "forbidden" } });
				else
					asked.then(
						(said) => answer({ said }),
						(error) => {
							console.error(`${call.method} failed:`, error);
							answer({ failure: failureOf(error) });
						},
					);
			},
			page: ({ thread, cursor }, answer) => {
				const { token } = this.held;
				if (!token) answer({ failure: { kind: "lost" } });
				else
					earlierRows(thread, cursor, token, this.leaves.signal).then(
						(said) => answer({ said }),
						(error) => {
							console.error("Earlier rows did not come:", error);
							answer({ failure: { kind: "lost" } });
						},
					);
			},
			stream: (call, item, end) => {
				// The screen of the conversation still follows its thread by itself, and would
				// have the server send all of it twice.
				if (call.method === "orchestration.subscribeThread") return;
				const stop = this.line?.rpc.subscribe(
					// As with a call, the state names the method and reads what comes.
					call.method as "orchestration.subscribeCommandOutput",
					call.input as never,
					item,
					(error) => {
						// The link says that the connection is gone.
						if (error?.kind === "closed") return;
						this.followed.delete(call.number);
						console.error(`${call.method} ended:`, error);
						end();
					},
				);
				if (stop) this.followed.set(call.number, stop);
			},
			stop: (stream) => {
				this.followed.get(stream)?.();
				this.followed.delete(stream);
			},
			pair: (code) => void this.exchangeCode(code),
			fold: (groups) => {
				try {
					localStorage.setItem(foldedKey, JSON.stringify(groups));
				} catch {
					// They are folded until the page closes.
				}
			},
			again: () => this.follow(),
		};
		this.desk = new Desk(
			{
				origin: window.location.origin.replace(/^http/, "ws"),
				korean,
				folded: readFolded(),
			},
			carries,
		);
	}

	readonly subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => this.listeners.delete(listener);
	};

	readonly view = () => this.held;

	/** Goes on with the session of this browser, or pairs by the link the page came with. */
	start(linkCode: string | null) {
		const active = () =>
			this.desk.ask({
				kind: "active",
				active: document.visibilityState === "visible" && document.hasFocus(),
			});
		window.addEventListener("focus", active);
		window.addEventListener("blur", active);
		document.addEventListener("visibilitychange", active);
		active();
		window.addEventListener("storage", (event) => {
			if (
				event.storageArea === localStorage &&
				(event.key === sessionKey || event.key === null)
			)
				this.anotherTab();
		});
		window.addEventListener("hashchange", () =>
			this.openLink(
				takePairingCode(new URL(window.location.href), window.history),
			),
		);
		if (linkCode === null) this.resume();
		else this.openLink(linkCode);
	}

	/** Has the browser pair with what the user typed. */
	pair(typed: string) {
		this.desk.ask({ kind: "pair", typed });
	}

	signOut() {
		this.exchange?.abort();
		const { token } = this.held;
		this.end(null);
		try {
			forgetSession(token);
		} catch {
			this.desk.ask({ kind: "notPaired", problem: "storageUnavailable" });
		}
	}

	/** Tries again what the connection line says did not work. */
	retry() {
		const { form, link } = this.desk.view();
		if (form.problem !== null)
			this.desk.ask({ kind: "notPaired", problem: null });
		if (link.kind !== "disconnected") return;
		if (link.reason === "offline") this.client?.retryNow();
		else if (link.reason === broken) this.desk.revive();
		else this.connect();
	}

	private hold(held: Held) {
		this.held = held;
		for (const listener of this.listeners) listener();
	}

	/** Goes by what this browser has stored. */
	private resume() {
		const saved = readSession();
		this.stored = saved.stored;
		if (saved.token) this.begin(saved.token, saved.canOperate);
		else if (saved.error)
			this.desk.ask({ kind: "notPaired", problem: saved.error });
	}

	private anotherTab() {
		this.exchange?.abort();
		this.end(null);
		if (!readSession().token) forgetShellCache();
		this.resume();
	}

	/** An empty `code` is that of a link that has none. */
	private openLink(code: string | null) {
		if (code === null) return;
		this.exchange?.abort();
		this.desk.ask({
			kind: "notPaired",
			problem: code ? null : "expiredCode",
		});
		if (code) this.pair(code);
	}

	private async exchangeCode(code: string) {
		this.exchange?.abort();
		const request = new AbortController();
		this.exchange = request;
		let problem: string | null = null;
		try {
			const paired = await pairAnew(code, request.signal);
			if (paired) {
				this.stored = paired.stored;
				this.begin(paired.token, paired.canOperate);
				return;
			}
		} catch (error) {
			problem = error instanceof ConnectionError ? error.issue : "refused";
		}
		if (!request.signal.aborted) this.desk.ask({ kind: "notPaired", problem });
	}

	private begin(token: string, canOperate: boolean) {
		if (this.held.signedIn) this.end(null);
		this.desk.ask({ kind: "signedIn", operates: canOperate });
		this.hold({ signedIn: true, token, canOperate });
		this.connect();
	}

	/** Ends it in this page, which then shows the form with this `problem`. */
	private end(problem: string | null) {
		this.client?.stop();
		this.client = undefined;
		this.leaves.abort();
		this.leaves = new AbortController();
		this.drop();
		this.desk.ask({ kind: "signedOut" });
		// The form works after a state that could not be brought back too.
		this.desk.revive();
		this.desk.ask({ kind: "notPaired", problem });
		this.hold(signedOut);
	}

	private connect() {
		const { token } = this.held;
		if (!token) return;
		this.client?.stop();
		this.client = new ReconnectingRpc(
			(signal) => socketUrl(token, signal),
			(state) => {
				this.drop();
				if (state === "connecting") this.desk.ask({ kind: "connecting" });
				else if (state === "expiredSession") this.expire();
				else this.desk.ask({ kind: "disconnected", reason: state });
			},
			(rpc, restart, ready) => {
				this.line = { rpc, restart, ready };
				this.desk.ask({ kind: "connected" });
				this.hold({ ...this.held, rpc });
				this.follow();
			},
		);
	}

	private drop() {
		this.line = undefined;
		this.streams = [];
		this.followed.clear();
		if (this.held.rpc) this.hold({ ...this.held, rpc: undefined });
	}

	private expire() {
		let problem = "expiredSession";
		try {
			// Another tab may have paired anew.
			if (localStorage.getItem(sessionKey) === this.stored) {
				forgetShellCache();
				localStorage.removeItem(sessionKey);
			}
		} catch {
			problem = "storageUnavailable";
		}
		this.end(problem);
	}

	/** Follows what the state goes by, from its beginning. */
	private follow() {
		const { line } = this;
		for (const stop of this.streams) stop();
		this.streams = [];
		if (!line) return;
		const { rpc, restart, ready } = line;
		this.streams = [
			rpc.subscribe(
				"subscribeServerConfig",
				undefined,
				(event) => this.desk.config(event),
				(error) => {
					// The list does without, as the desktop's does.
					if (error?.kind !== "closed")
						console.error("The server's config stopped:", error);
				},
			),
			rpc.subscribe(
				shellMethod,
				fullShell,
				(item) => {
					if (item.kind === "snapshot-required") return restart();
					this.desk.shell(item);
					if (item.kind === "synchronized") ready();
				},
				(error) => {
					if (error?.kind === "closed") return;
					this.client?.stop();
					this.drop();
					this.desk.ask({ kind: "disconnected", reason: "shellUnavailable" });
				},
			),
		];
	}
}

/** What the page has of the session, as it changes. */
export function useSession(session: Session) {
	return useSyncExternalStore(session.subscribe, session.view);
}
