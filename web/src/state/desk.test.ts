import { beforeEach, expect, it, vi } from "vitest";
import type { Answer, Carries } from "./desk";
import type {
	wire$Ask as Ask,
	wire$Call as Call,
	wire$Row as Row,
	wire$Talk as Talk,
	wire$Turn as Turn,
} from "./generated";

const nothing: Turn = {
	form: null,
	link: null,
	place: null,
	folded: null,
	list: null,
	noneMatch: null,
	pair: null,
	cards: [],
	talk: null,
	said: null,
	composer: null,
	typed: null,
	calls: [],
	pages: [],
	streams: [],
	ended: [],
	wake: 1e9,
	left: [],
};
/** What each state of the module was told, in their order. */
const told: string[][] = [];
/** The next of these inputs is the last that the state takes. */
let breaksAt = "";
let breaksFor = 0;

const thread = (id: string): Row => ({
	kind: "thread",
	thread: id,
	grouped: false,
	working: false,
	lines: 1,
});
const loading: Talk = {
	thread: "a",
	blank: { kind: "loading" },
	closed: null,
	older: { kind: "nothing" },
};
/** What a state has the page follow as it goes to a thread. */
const follows: Call = { number: 7, method: "follows", input: null };
const asks: Call = { number: 1, method: "asks", input: null };

/** What a real state says to these. */
function turnOf(input: Ask | { kind: "shell" | "answer" }): Partial<Turn> {
	switch (input.kind) {
		case "connected":
			return { link: { kind: "loading" } };
		case "disconnected":
			return { link: { kind: "disconnected", reason: input.reason } };
		case "go":
			return input.thread
				? {
						place: { thread: input.thread, open: null },
						talk: loading,
						streams: [follows],
					}
				: { place: { thread: null, open: null }, ended: [follows.number] };
		case "search":
			return input.query ? { calls: [asks] } : {};
		case "shell":
			return {
				link: { kind: "connected" },
				place: {
					thread: "a",
					open: {
						title: "A",
						project: "Harbor",
						badge: { kind: "noProject" },
						status: null,
					},
				},
				list: { start: 0, removed: 0, rows: [thread("a")] },
				talk: loading,
			};
		default:
			return {};
	}
}

// Stands in for the module, whose states take nothing once they are free or broke.
vi.mock("./pkg/tern_web.js", () => {
	class Desk {
		private gone = false;
		private readonly inputs: string[] = [];
		constructor() {
			told.push(this.inputs);
		}
		private input(name: string, turn: Partial<Turn>) {
			if (this.gone) throw new Error("null pointer passed to rust");
			this.inputs.push(name);
			if (name === breaksAt && breaksFor-- > 0) {
				this.gone = true;
				throw new WebAssembly.RuntimeError("unreachable");
			}
			return JSON.stringify({ ...nothing, ...turn });
		}
		apply(ask: string) {
			const input: Ask = JSON.parse(ask);
			return this.input(input.kind, turnOf(input));
		}
		shell(item: string) {
			if (item === '"unreadable"') throw new Error("missing field");
			return this.input("shell", turnOf({ kind: "shell" }));
		}
		answer = () => this.input("answer", {});
		failed = () => this.input("failed", {});
		streamed = (_: number, item: string) =>
			this.input("streamed", {
				talk: { ...loading, blank: null },
				said: { start: 0, removed: 0, rows: [JSON.parse(item)] },
			});
		ended = () => this.input("ended", {});
		free() {
			this.gone = true;
		}
	}
	return { default: vi.fn(), Desk, words: vi.fn() };
});

const item = (name: string) => name as never;

async function desk(carries: Partial<Carries> = {}) {
	const { Desk } = await import("./desk");
	const none = () => {};
	const opening = { origin: "ws://server.example", korean: false, folded: [] };
	return new Desk(opening, {
		call: none,
		pair: none,
		fold: none,
		again: none,
		page: none,
		stream: none,
		stop: none,
		...carries,
	});
}

beforeEach(() => {
	told.length = 0;
	breaksFor = 0;
	vi.spyOn(console, "error").mockImplementation(() => {});
});

it("takes nothing once it is closed, as an answer that comes late", async () => {
	const answers: ((answer: Answer) => void)[] = [];
	const page = await desk({ call: (_, answer) => answers.push(answer) });
	page.ask({ kind: "search", query: "a", composing: false });
	answers[0]({ said: { matches: [] } });
	expect(told).toEqual([["search", "answer"]]);
	page.close();
	answers[0]({ failure: { kind: "lost" } });
	page.ask({ kind: "connected" });
	expect(told[0]).toHaveLength(2);
});

it("skips what it cannot read and goes on", async () => {
	const page = await desk();
	page.shell(item("unreadable"));
	page.shell(item("read"));
	expect(told).toEqual([["shell"]]);
	expect(page.view().rows).toHaveLength(1);
});

/** One that shows a thread and a search, whose state breaks as it wakes. */
async function atWork(carries: Partial<Carries> = {}) {
	const page = await desk(carries);
	page.ask({ kind: "signedIn", operates: true });
	page.ask({ kind: "connected" });
	page.ask({ kind: "search", query: "a", composing: false });
	page.shell(item("all"));
	return page;
}

it("puts another state in the place of one that broke, and shows all as before meanwhile", async () => {
	const again = vi.fn();
	const answers: ((answer: Answer) => void)[] = [];
	const page = await atWork({
		again,
		call: (_, answer) => answers.push(answer),
	});
	const before = page.view();
	breaksAt = "woke";
	breaksFor = 1;
	page.ask({ kind: "woke" });
	expect(told[1]).toEqual([
		"active",
		"signedIn",
		"go",
		"typed",
		"search",
		"sight",
		"connected",
	]);
	expect(again).toHaveBeenCalledOnce();
	expect(page.view()).toEqual(before);
	// What the first had asked for is not the second's.
	answers[0]({ said: { matches: [] } });
	expect(told[1]).not.toContain("answer");

	page.shell(item("all"));
	expect(page.view()).toEqual(before);
	page.ask({ kind: "disconnected", reason: "offline" });
	expect(page.view().link).toEqual({ kind: "disconnected", reason: "offline" });
});

it("leaves out the search that broke the state, and searches on", async () => {
	const calls: Call[] = [];
	const page = await atWork({ call: (call) => calls.push(call) });
	breaksAt = "search";
	breaksFor = 1;
	page.ask({ kind: "search", query: "bad", composing: false });
	page.shell(item("all"));
	expect(page.view().link).toEqual({ kind: "connected" });
	expect(told).toHaveLength(2);
	const before = calls.length;
	page.ask({ kind: "search", query: "good", composing: false });
	expect(calls).toHaveLength(before + 1);
});

it("says so once the next one breaks too, and tries again as the user asks", async () => {
	const again = vi.fn();
	const page = await atWork({ again });
	const { rows } = page.view();
	breaksAt = "shell";
	breaksFor = 2;
	page.shell(item("bad"));
	page.shell(item("bad"));
	expect(told).toHaveLength(2);
	expect(page.view()).toMatchObject({
		rows,
		link: { kind: "disconnected", reason: "broken" },
	});
	page.shell(item("ignored"));
	page.revive();
	expect(told).toHaveLength(3);
	expect(again).toHaveBeenCalledTimes(2);
	page.shell(item("all"));
	expect(page.view()).toMatchObject({ rows, link: { kind: "connected" } });
});

it("begins with the form alone where the user signed out of what could not be brought back", async () => {
	const again = vi.fn();
	const page = await atWork({ again });
	breaksAt = "shell";
	breaksFor = 2;
	page.shell(item("bad"));
	page.shell(item("bad"));
	page.ask({ kind: "signedOut" });
	page.revive();
	expect(told[2]).toEqual(["active"]);
	expect(again).toHaveBeenCalledOnce();
	expect(page.view().rows).toEqual([]);
});

it("does not begin anew forever where each state breaks by itself a little later", async () => {
	const page = await atWork();
	breaksAt = "woke";
	breaksFor = 9;
	page.ask({ kind: "woke" });
	page.shell(item("all"));
	page.ask({ kind: "woke" });
	expect(told).toHaveLength(2);
	expect(page.view().link).toEqual({ kind: "disconnected", reason: "broken" });
});

/** One on a thread, and the last that it was told to follow. */
async function onThread(stop = vi.fn()) {
	const streams: { item: (item: unknown) => void; end: () => void }[] = [];
	const page = await desk({
		stream: (_, item, end) => streams.push({ item, end }),
		stop,
	});
	page.ask({ kind: "signedIn", operates: true });
	page.ask({ kind: "go", thread: "a" });
	return { page, streams, stop };
}

it("follows what the state names, and no more once that is over", async () => {
	const { page, streams, stop } = await onThread();
	streams[0].item("one");
	expect(page.view()).toMatchObject({ said: ["one"], talk: { blank: null } });
	page.ask({ kind: "go", thread: null });
	expect(stop).toHaveBeenCalledWith(follows.number);
	streams[0].end();
	expect(told[0].slice(-2)).toEqual(["go", "ended"]);
});

it("keeps the conversation until the next state has its thread", async () => {
	const { page, streams, stop } = await onThread();
	streams[0].item("one");
	breaksAt = "woke";
	breaksFor = 1;
	page.ask({ kind: "woke" });
	expect(stop).toHaveBeenCalledWith(follows.number);
	expect(streams).toHaveLength(2);
	page.shell(item("all"));
	expect(page.view()).toMatchObject({ said: ["one"], talk: { blank: null } });
	// What the first followed is nobody's now.
	streams[0].item("late");
	expect(told[1]).not.toContain("streamed");
	streams[1].item("two");
	expect(page.view().said).toEqual(["two"]);
});
