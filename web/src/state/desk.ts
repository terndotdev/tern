import type {
	server$ConfigStreamEvent,
	shell$ShellStreamItem,
} from "../protocol/generated";
import type {
	wire$Ask as Ask,
	wire$Call as Call,
	wire$Card as Card,
	wire$Composer as Composer,
	wire$Failure as Failure,
	wire$Form as Form,
	wire$Link as Link,
	wire$Opening as Opening,
	wire$Page as Page,
	wire$Place as Place,
	wire$Row as Row,
	wire$Talk as Talk,
	wire$TalkRow as TalkRow,
	wire$Turn as Turn,
	wire$Words as Words,
} from "./generated";
import init, { Desk as Core, words as wordsOf } from "./pkg/tern_web.js";
import { spliced } from "./splice";

/** Loads the desktop's rules. Nothing else of this folder works before. */
export const load = init;

/** The words of the sidebar, from the desktop's own table. */
export function sidebarWords(korean: boolean): Words {
	return JSON.parse(wordsOf(korean));
}

/** What the page shows. Each part is the same object while nothing in it changed. */
export type View = {
	form: Form;
	link: Link;
	place: Place;
	rows: readonly Row[];
	/** The search leaves no thread. */
	noneMatch: boolean;
	/** The conversation of the thread on screen. */
	talk: Talk;
	said: readonly TalkRow[];
	composer: Composer;
	/** What the text field is to hold, another object each time that the state puts something there. */
	typed: { readonly text: string };
};

/** What came of a call. */
export type Answer = { said: unknown } | { failure: Failure };

/** What the state has the page do. */
export type Carries = {
	/** Asks the server. What that says goes to `answer`, or why it did not do it. */
	call: (call: Call, answer: (answer: Answer) => void) => void;
	/** Fetches earlier rows of a conversation, which go to `answer` as what a call gets does. */
	page: (page: Page, answer: (answer: Answer) => void) => void;
	/**
	 * Follows this until `stop` of its number, or the connection ends. Each item goes to `item`,
	 * and `end` hears that the server ended it.
	 */
	stream: (call: Call, item: (item: unknown) => void, end: () => void) => void;
	stop: (stream: number) => void;
	/** Exchanges this code for a session. */
	pair: (code: string) => void;
	/** Keeps which groups are folded, for the next time the page opens. */
	fold: (groups: string[]) => void;
	/** Follows the server anew on the connection there is, as the state lost what it said. */
	again: () => void;
};

/** The reason that the link gives once the state could not be brought back. */
export const broken = "broken";

/** A state that breaks twice within this many milliseconds breaks by what it is given. */
const soon = 60_000;

const nothing: View = {
	form: { pairing: false, problem: null },
	link: { kind: "connecting" },
	place: { thread: null, open: null },
	rows: [],
	noneMatch: false,
	talk: {
		thread: null,
		blank: { kind: "loading" },
		closed: null,
		older: { kind: "nothing" },
	},
	said: [],
	composer: { blocked: "readOnly", declines: null, send: "", failed: null },
	typed: { text: "" },
};

/**
 * The page's end of the boundary to tern-state: it hands in what happened with the time, keeps
 * what shows, wakes the state when it asked for that and passes on what to ask the server.
 *
 * A panic in the module leaves a state that nothing can be asked of. Another then takes its
 * place, which hears where the user was and follows the server anew. What showed stays until it
 * has the threads, so what the user types in the page stays too.
 */
export class Desk {
	private core: Core;
	/** As the state has it, and as the page shows it. */
	private now = nothing;
	private shown = nothing;
	/** What showed as the last state broke, while the next has no threads yet. */
	private before?: View;
	/** The conversation that showed then, until the next has the thread. */
	private kept?: Pick<View, "talk" | "said">;
	private brokeAt = Number.NEGATIVE_INFINITY;
	/** What the page follows for the state there is. */
	private readonly streams = new Set<number>();
	/** Of the threads that were in sight. Only those in sight now are as they should be. */
	private readonly cards = new Map<string, Card>();
	private readonly listeners = new Set<() => void>();
	private timer?: ReturnType<typeof setTimeout>;
	private ended?: "closed" | "broken";
	/** What the state was told that it does not tell back, for the next one. */
	private readonly told = {
		signedIn: false,
		operates: false,
		typed: "",
		link: { kind: "connecting" } as Ask,
		active: true,
		query: "",
		sight: { start: 0, end: 0 },
	};

	constructor(
		private readonly opening: Opening,
		private readonly carries: Carries,
	) {
		this.core = this.fresh();
	}

	readonly subscribe = (listener: () => void) => {
		this.listeners.add(listener);
		return () => this.listeners.delete(listener);
	};

	readonly view = () => this.shown;

	readonly card = (thread: string) => this.cards.get(thread);

	ask(ask: Ask) {
		this.note(ask);
		const broke = this.take((core, now, time) =>
			core.apply(JSON.stringify(ask), now, time),
		);
		// A search that broke the state would break the next as well.
		if (ask.kind === "search" && !broke) this.told.query = ask.query;
	}

	shell(item: shell$ShellStreamItem) {
		this.take((core, now, time) => core.shell(JSON.stringify(item), now, time));
	}

	config(event: server$ConfigStreamEvent) {
		this.take((core, now, time) =>
			core.config(JSON.stringify(event), now, time),
		);
	}

	/** Tries once more after the state could not be brought back. */
	revive() {
		if (this.ended !== "broken") return;
		this.ended = undefined;
		this.brokeAt = Number.NEGATIVE_INFINITY;
		this.replace();
	}

	close() {
		this.ended = "closed";
		clearTimeout(this.timer);
		this.listeners.clear();
		this.core.free();
	}

	private fresh() {
		return new Core(
			JSON.stringify(this.opening),
			performance.now(),
			Date.now(),
		);
	}

	private note(ask: Ask) {
		const { told } = this;
		switch (ask.kind) {
			case "signedIn":
				told.signedIn = true;
				told.operates = ask.operates;
				told.link = { kind: "connecting" };
				break;
			case "signedOut":
				told.signedIn = false;
				told.query = "";
				told.typed = "";
				this.cards.clear();
				break;
			case "connecting":
			case "connected":
			case "disconnected":
				told.link = ask;
				break;
			case "typed":
				told.typed = ask.text;
				break;
			case "active":
				told.active = ask.active;
				break;
			case "sight":
				told.sight = { start: ask.start, end: ask.end };
		}
	}

	/** Gives whether the state broke by it. */
	private take(input: (core: Core, now: number, time: number) => string) {
		// The module let go of its state. What was asked of the server can still be refused,
		// as its socket closes after this.
		if (this.ended) return false;
		let turn: Turn;
		try {
			turn = JSON.parse(input(this.core, performance.now(), Date.now()));
		} catch (error) {
			// What the module only could not read costs itself alone, as on the desktop.
			const broke = error instanceof WebAssembly.RuntimeError;
			if (broke) this.replace();
			else console.error("tern could not read what came:", error);
			return broke;
		}
		this.show(turn);
		return false;
	}

	private show(turn: Turn) {
		if (turn.left.length)
			console.debug("The page does not do yet:", ...turn.left);
		clearTimeout(this.timer);
		this.timer = setTimeout(
			() => this.ask({ kind: "woke" }),
			Math.max(0, turn.wake - performance.now()),
		);
		const { form, link, place, list, noneMatch, talk, said } = turn;
		const { composer, typed } = turn;
		if (typed !== null) this.told.typed = typed;
		for (const card of turn.cards) this.cards.set(card.thread, card);
		const parts = [form, link, place, list, noneMatch, talk, said];
		if ([...parts, composer, typed].some((part) => part !== null))
			this.now = {
				form: form ?? this.now.form,
				link: link ?? this.now.link,
				place: place ?? this.now.place,
				rows: list ? spliced(this.now.rows, list) : this.now.rows,
				noneMatch: noneMatch ?? this.now.noneMatch,
				talk: talk ?? this.now.talk,
				said: said
					? [
							...this.now.said.slice(0, said.start),
							...said.rows,
							...this.now.said.slice(said.start + said.removed),
						]
					: this.now.said,
				composer: composer ?? this.now.composer,
				typed: typed === null ? this.now.typed : { text: typed },
			};
		if (this.now.link.kind === "connected") this.before = undefined;
		this.publish(turn.cards.length > 0);
		if (turn.folded) {
			this.opening.folded = turn.folded;
			this.carries.fold(turn.folded);
		}
		const { core } = this;
		// The numbers of a state that broke are nobody's now.
		const ours =
			<T extends unknown[]>(take: (...said: T) => void) =>
			(...said: T) => {
				if (core === this.core) take(...said);
			};
		for (const call of turn.calls)
			this.carries.call(
				call,
				ours((answer: Answer) => this.answer(call.number, answer)),
			);
		for (const page of turn.pages)
			this.carries.page(
				page,
				ours((answer: Answer) => this.answer(page.number, answer)),
			);
		for (const stream of turn.ended) this.stop(stream);
		for (const stream of turn.streams) {
			this.streams.add(stream.number);
			this.carries.stream(
				stream,
				ours((item: unknown) => this.streamed(stream.number, item)),
				ours(() => this.streamEnded(stream.number)),
			);
		}
		if (turn.pair !== null) this.carries.pair(turn.pair);
	}

	private answer(number: number, answer: Answer) {
		this.take((core, now, time) =>
			"said" in answer
				? core.answer(number, JSON.stringify(answer.said ?? null), now, time)
				: core.failed(number, JSON.stringify(answer.failure), now, time),
		);
	}

	private streamed(number: number, item: unknown) {
		this.take((core, now, time) =>
			core.streamed(number, JSON.stringify(item), now, time),
		);
	}

	private streamEnded(number: number) {
		this.streams.delete(number);
		this.take((core, now, time) => core.ended(number, now, time));
	}

	private stop(stream: number) {
		this.streams.delete(stream);
		this.carries.stop(stream);
	}

	private publish(cards = false) {
		const same = this.now === this.shown;
		this.shown = this.now;
		if (this.before) {
			const { link, place } = this.now;
			const { rows, place: was } = this.before;
			this.shown = {
				...this.now,
				rows,
				place:
					place.open || place.thread !== was.thread
						? place
						: { ...place, open: was.open },
				// The connection itself is as it was.
				link: link.kind === "loading" ? { kind: "connected" } : link,
			};
		} else if (same && !cards) return;
		if (this.kept) {
			const { blank, thread } = this.now.talk;
			// It is nowhere for a moment, before it hears where the user was.
			const comes =
				blank?.kind === "loading" &&
				(thread === null || thread === this.kept.talk.thread);
			if (comes) this.shown = { ...this.shown, ...this.kept };
			else this.kept = undefined;
		}
		for (const listener of this.listeners) listener();
	}

	/** Puts another state in the place of the one that broke, unless that one was such. */
	private replace() {
		clearTimeout(this.timer);
		for (const stream of this.streams) this.stop(stream);
		const was = this.shown;
		const time = performance.now();
		const again = this.before !== undefined || time - this.brokeAt < soon;
		this.brokeAt = time;
		try {
			if (again) throw new Error("tern's rules broke twice");
			// The one that broke is not freed: the module takes it for one still at work.
			this.core = this.fresh();
		} catch (error) {
			console.error(error);
			this.ended = "broken";
			this.before = undefined;
			this.kept = undefined;
			this.now = { ...was, link: { kind: "disconnected", reason: broken } };
			this.publish();
			return;
		}
		const { signedIn, operates, typed, link, active, query, sight } = {
			...this.told,
		};
		this.before = signedIn ? was : undefined;
		this.kept = signedIn ? { talk: was.talk, said: was.said } : undefined;
		this.now = nothing;
		const asks: Ask[] = [{ kind: "active", active }];
		if (was.form.problem !== null)
			asks.push({ kind: "notPaired", problem: was.form.problem });
		if (signedIn) {
			asks.push(
				{ kind: "signedIn", operates },
				{ kind: "go", thread: was.place.thread },
				{ kind: "typed", text: typed, composing: false },
			);
			for (const row of was.rows)
				if (row.kind === "shelf" && row.open)
					asks.push({ kind: "unfold", shelf: row.shelf });
			asks.push({ kind: "search", query, composing: false });
			asks.push({ kind: "sight", ...sight }, link);
		}
		for (const ask of asks) this.ask(ask);
		if (signedIn && !this.ended) this.carries.again();
	}
}

export type { Card, Row, Talk, TalkRow, Words };
