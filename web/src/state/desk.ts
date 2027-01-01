import type {
	server$ConfigStreamEvent,
	shell$ShellStreamItem,
} from "../protocol/generated";
import type {
	wire$Ask as Ask,
	wire$Call as Call,
	wire$Card as Card,
	wire$Row as Row,
	wire$Turn as Turn,
} from "./generated";
import init, { Desk as Core } from "./pkg/tern_web.js";
import { spliced } from "./splice";

/** Loads the desktop's rules. Nothing else of this folder works before. */
export const load = init;

/**
 * The page's end of the boundary to tern-state: it hands in what happened with the time, keeps
 * the rows and their cards, wakes the state when it asked for that and passes on what to ask the
 * server.
 */
export class Desk {
	private shown: readonly Row[] = [];
	/** Of the threads that were in sight. Only those in sight now are as they should be. */
	private readonly cards = new Map<string, Card>();
	private readonly core: Core;
	private readonly listeners = new Set<() => void>();
	private timer?: ReturnType<typeof setTimeout>;
	private closed = false;

	/** What the server says to a `call` goes to `answer`. */
	constructor(private readonly call: (call: Call) => void) {
		const opening = {
			origin: window.location.origin.replace(/^http/, "ws"),
			korean: /^ko(-|$)/i.test(navigator.language),
		};
		this.core = new Core(
			JSON.stringify(opening),
			performance.now(),
			Date.now(),
		);
	}

	readonly subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => this.listeners.delete(listener);
	};

	readonly rows = () => this.shown;

	readonly card = (thread: string) => this.cards.get(thread);

	ask(ask: Ask) {
		this.take((now, time) => this.core.apply(JSON.stringify(ask), now, time));
	}

	shell(item: shell$ShellStreamItem) {
		this.take((now, time) => this.core.shell(JSON.stringify(item), now, time));
	}

	config(event: server$ConfigStreamEvent) {
		this.take((now, time) =>
			this.core.config(JSON.stringify(event), now, time),
		);
	}

	/** Nothing `said` is a refusal, or a server that can no longer answer. */
	answer(call: Call, said?: unknown) {
		const text = said === undefined ? undefined : JSON.stringify(said);
		this.take((now, time) => this.core.answer(call.number, text, now, time));
	}

	close() {
		this.closed = true;
		clearTimeout(this.timer);
		this.listeners.clear();
		this.core.free();
	}

	private take(input: (now: number, time: number) => string) {
		// The module let go of its state. What was asked of the server can still be refused,
		// as its socket closes after this.
		if (this.closed) return;
		const turn: Turn = JSON.parse(input(performance.now(), Date.now()));
		if (turn.left.length)
			console.debug("The page does not do yet:", ...turn.left);
		clearTimeout(this.timer);
		this.timer = setTimeout(
			() => this.ask({ kind: "woke" }),
			Math.max(0, turn.wake - performance.now()),
		);
		if (turn.list) this.shown = spliced(this.shown, turn.list);
		for (const card of turn.cards) this.cards.set(card.thread, card);
		if (turn.list || turn.cards.length)
			for (const listener of this.listeners) listener();
		for (const call of turn.calls) this.call(call);
	}
}
