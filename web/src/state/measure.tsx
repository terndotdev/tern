// Measures the desktop's rules in the browser that opens it, page by page, and sends what it
// found to web/measure-state.ts, which also serves it (docs/web.md, "Measuring").

import { useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import type { shell$ShellStreamItem as ShellItem } from "../protocol/generated";
import { fullShell, ReconnectingRpc, shellMethod } from "../rpc";
import { Desk, load, sidebarWords } from "./desk";
import { beginning, type Change, changed, changes, fakeServer } from "./fake";
import { ThreadList } from "./list";
import "../styles.css";

type Result = Record<string, string | number>;

const threads = 1000;
/** What a tall window shows with the rows that are ready past its edges. */
const rowsInSight = 50;
const query = new URLSearchParams(window.location.search);
const began = performance.now();

/** Once what was drawn last is on screen, as near as a page can tell. */
const painted = () =>
	new Promise<number>((resolve) =>
		requestAnimationFrame(() => setTimeout(() => resolve(performance.now()))),
	);

const round = (value: number) => Math.round(value * 100) / 100;

function summary(times: number[]): Result {
	const sorted = [...times].sort((a, b) => a - b);
	return {
		median: round(sorted[Math.floor(sorted.length / 2)]),
		p95: round(sorted[Math.floor(sorted.length * 0.95)]),
		longest: round(sorted[sorted.length - 1]),
		mean: round(times.reduce((sum, time) => sum + time, 0) / times.length),
	};
}

/** Safari gives whole milliseconds, so what is short is timed by many at once. */
function timed(times: number, work: (turn: number) => void) {
	const start = performance.now();
	for (let turn = 0; turn < times; turn++) work(turn);
	return round((performance.now() - start) / times);
}

/** A page with a session, and nothing to answer it. */
function open() {
	const opening = { origin: "ws://server.example", korean: false, folded: [] };
	const nothing = () => {};
	const desk = new Desk(opening, {
		call: nothing,
		page: nothing,
		stream: nothing,
		stop: nothing,
		pair: nothing,
		fold: nothing,
		again: nothing,
	});
	desk.ask({ kind: "signedIn", operates: true });
	return desk;
}

function List({ desk }: { desk: Desk }) {
	const { rows } = useSyncExternalStore(desk.subscribe, desk.view);
	return (
		<div className="flex h-dvh flex-col">
			<ThreadList
				rows={rows}
				desk={desk}
				text={sidebarWords(false)}
				searching={false}
				picked={() => {}}
			/>
		</div>
	);
}

function show(desk: Desk) {
	const element = document.getElementById("list");
	if (!element) throw new Error("the page has no place for the list");
	const root = createRoot(element);
	root.render(<List desk={desk} />);
	return root;
}

/** Follows the fake server over its socket until `stop`. */
function follow(desk: Desk) {
	let items = 0;
	let whole: (() => void) | undefined;
	const synchronized = new Promise<void>((resolve) => {
		whole = resolve;
	});
	const client = new ReconnectingRpc(
		async () =>
			new URL(window.location.href.replace(/^http(.*\/).*$/, "ws$1ws")),
		(state) => desk.ask({ kind: "disconnected", reason: state }),
		(connection, restart, ready) => {
			desk.ask({ kind: "connected" });
			connection.subscribe(
				shellMethod,
				fullShell,
				(item) => {
					items++;
					desk.shell(item);
					if (item.kind === "synchronized") {
						ready();
						whole?.();
					}
				},
				restart,
			);
		},
	);
	return { synchronized, items: () => items, stop: () => client.stop() };
}

/** From opening the page to the first list, with an empty cache. */
async function firstList(): Promise<Result> {
	const asked = performance.now();
	const { memory } = await load();
	const loaded = performance.now();
	const desk = open();
	show(desk);
	const { synchronized } = follow(desk);
	await synchronized;
	const shown = await painted();
	const module = performance
		.getEntriesByType("resource")
		.find((entry) => entry.name.endsWith(".wasm")) as
		| PerformanceResourceTiming
		| undefined;
	return {
		"script began, ms after opening": round(began),
		"module asked for to ready, ms": round(loaded - asked),
		"module downloaded, ms": module ? round(module.duration) : "unknown",
		"module on the wire, bytes": module?.encodedBodySize ?? "unknown",
		"first list shown, ms after opening": round(shown),
		rows: desk.view().rows.length,
		"module's memory, MB": round(memory.buffer.byteLength / 1e6),
	};
}

/** What one input costs, apart from drawing and with it. */
async function inputs(): Promise<Result> {
	const { memory } = await load();
	const results: Result = {};
	const note = (name: string, values: Result) => {
		for (const [key, value] of Object.entries(values))
			results[`${name}, ${key}`] = value;
	};

	const address = performance
		.getEntriesByType("resource")
		.find((entry) => entry.name.endsWith(".wasm"))?.name;
	if (address) {
		const bytes = await (await fetch(address)).arrayBuffer();
		const compiles = [];
		for (let turn = 0; turn < 5; turn++) {
			const start = performance.now();
			await WebAssembly.compile(bytes);
			compiles.push(performance.now() - start);
		}
		note("compile the module, ms", summary(compiles));
	}

	const now = Date.now();
	const server = fakeServer(threads, now);
	const [snapshot, end] = beginning(server, 1);
	results["snapshot, bytes"] = JSON.stringify(snapshot).length;
	const snapshots = [];
	for (let turn = 0; turn < 10; turn++) {
		const desk = open();
		desk.ask({ kind: "connected" });
		const start = performance.now();
		desk.shell(snapshot);
		snapshots.push(performance.now() - start);
		desk.close();
	}
	note("apply a snapshot, ms", summary(snapshots));
	// Of that, what it costs to hand over: the same text as an item no rule reads.
	const unread = { ...snapshot, kind: "of a newer server" } as ShellItem;
	const idle = open();
	results["hand a snapshot over unread, ms"] = timed(10, () =>
		idle.shell(unread),
	);
	results["write a snapshot as JSON, ms"] = timed(10, () =>
		JSON.stringify(snapshot),
	);
	idle.close();

	for (const settled of [false, true]) {
		const desk = open();
		desk.ask({ kind: "connected" });
		desk.shell(snapshot);
		desk.shell(end);
		if (settled) desk.ask({ kind: "unfold", shelf: "settled" });
		desk.ask({ kind: "sight", start: 0, end: rowsInSight });
		const list = `${desk.view().rows.length} rows`;
		const rows = new Map(server.threads.map((row) => [row.id, row]));
		let sequence = 1;
		// A thread that is not on a shelf, so its place follows what the user wrote.
		const ids = server.threads
			.filter((_, index) => index >= 20 && index % 4 === 0)
			.map((row) => row.id);
		const next = (change: Change, turn: number): ShellItem => {
			const id = ids[(turn * 7) % ids.length];
			const was = rows.get(id);
			if (!was) throw new Error("a thread is gone");
			const thread = changed(was, change, turn, now + turn * 1000);
			rows.set(id, thread);
			return {
				kind: "thread.updated",
				sequence: ++sequence,
				location: "active",
				thread,
			};
		};
		for (const change of changes)
			results[`${list}: apply a change ${change}, ms`] = timed(200, (turn) =>
				desk.shell(next(change, turn)),
			);
		results[`${list}: a second passes, ms`] = timed(200, () =>
			desk.ask({ kind: "woke" }),
		);
		results[`${list}: an input that changes nothing, ms`] = timed(1000, () =>
			desk.ask({ kind: "sight", start: 0, end: rowsInSight }),
		);
		results[`${list}: other rows come in sight, ms`] = timed(200, (turn) => {
			const start = (turn * rowsInSight) % desk.view().rows.length;
			desk.ask({ kind: "sight", start, end: start + rowsInSight });
		});

		const root = show(desk);
		await painted();
		for (const change of changes) {
			const frames = [];
			for (let turn = 0; turn < 60; turn++) {
				await new Promise(requestAnimationFrame);
				const start = performance.now();
				desk.shell(next(change, turn));
				frames.push((await painted()) - start);
			}
			note(
				`${list}: a change ${change} until it is drawn, ms`,
				summary(frames),
			);
		}
		root.unmount();
		desk.close();
	}
	results["module's memory after that, MB"] = round(
		memory.buffer.byteLength / 1e6,
	);
	return results;
}

/**
 * `h = h * 31 + i` for each `i` below its argument, by hand:
 * (func (export "mix") (param i32) (result i32) ...). `mix` below is the same in JavaScript.
 */
const mixModule = new Uint8Array([
	0, 97, 115, 109, 1, 0, 0, 0, 1, 6, 1, 96, 1, 127, 1, 127, 3, 2, 1, 0, 7, 7, 1,
	3, 109, 105, 120, 0, 0, 10, 35, 1, 33, 1, 2, 127, 3, 64, 32, 2, 65, 31, 108,
	32, 1, 106, 33, 2, 32, 1, 65, 1, 106, 33, 1, 32, 1, 32, 0, 72, 13, 0, 11, 32,
	2, 11,
]);

function mix(n: number) {
	let hash = 0;
	for (let i = 0; i < n; i++) hash = (Math.imul(hash, 31) + i) | 0;
	return hash;
}

/** How many rounds of `work` fit in a millisecond, once it has run for half a second. */
function speed(work: (n: number) => number) {
	let hash = 0;
	let rounds = 0;
	let start = performance.now();
	for (let turn = 0, warm = false; ; turn++) {
		const elapsed = performance.now() - start;
		if (elapsed >= 500) {
			if (warm) break;
			warm = true;
			rounds = 0;
			start = performance.now();
		}
		// Another number each time, so no engine can keep the last result.
		const n = 10_000 + (turn % 64);
		hash ^= work(n);
		rounds += n;
	}
	if (hash === 0.5) throw new Error("the loop was left out");
	return Math.round(rounds / (performance.now() - start));
}

/**
 * Whether the browser compiles what runs often or only interprets it, which a page is never told.
 * Compiled, either loop makes about a million rounds in a millisecond, and interpreted under a
 * tenth of that.
 */
async function engine(): Promise<Result> {
	const results: Result = {};
	const { instance } = await WebAssembly.instantiate(mixModule);
	const inModule = instance.exports.mix as (n: number) => number;
	if (inModule(1000) !== mix(1000)) throw new Error("the two loops differ");
	const script = speed(mix);
	const module = speed(inModule);
	results["the loop in JavaScript, rounds per ms"] = script;
	results["the loop in WebAssembly, rounds per ms"] = module;
	return results;
}

/** What is held after following a server for some minutes. */
async function memory(minutes: number, step: (text: string) => void) {
	const { memory } = await load();
	const desk = open();
	show(desk);
	const { synchronized, items, stop } = follow(desk);
	await synchronized;
	const results: Result = {};
	const started = Date.now();
	let longest = 0;
	let last = performance.now();
	const watch = setInterval(() => {
		longest = Math.max(longest, performance.now() - last - 100);
		last = performance.now();
	}, 100);
	const note = (minute: number) => {
		const own = "memory" in performance && performance.memory;
		const heap =
			own && typeof own === "object" && "usedJSHeapSize" in own
				? `, scripts ${round(Number(own.usedJSHeapSize) / 1e6)} MB`
				: "";
		results[`after ${minute} min`] =
			`module ${round(memory.buffer.byteLength / 1e6)} MB${heap}, ${items()} items`;
	};
	note(0);
	for (let minute = 1; minute <= minutes; minute++) {
		await new Promise((resolve) =>
			setTimeout(resolve, started + minute * 60_000 - Date.now()),
		);
		if (minute % 5 === 0 || minute === minutes) note(minute);
		step(`${minute} of ${minutes} min`);
	}
	clearInterval(watch);
	stop();
	results["longest the page was held up, ms"] = round(Math.max(0, longest));
	return results;
}

/** Each page load measures one thing, so none finds the cache or the heap of another. */
const steps = (query.get("steps") ?? "fast,fast,fast,slow,plain,inputs").split(
	",",
);
const place = Number(query.get("step") ?? 0);
const kept = "tern.measure";

function report(results: [string, Result][], status: string) {
	const element = document.getElementById("report");
	if (!element) return;
	element.textContent = [
		status,
		...results.map(([name, values]) =>
			[
				`\n${name}`,
				...Object.entries(values).map(([key, value]) => `  ${key}: ${value}`),
			].join("\n"),
		),
	].join("\n");
}

async function run() {
	const before: [string, Result][] =
		place === 0 ? [] : JSON.parse(sessionStorage.getItem(kept) ?? "[]");
	const step = steps[place];
	if (step === undefined) {
		report(before, "Finished. This page can be closed.");
		return;
	}
	const head = `Measuring ${place + 1} of ${steps.length}: ${step}. Keep this page in front.`;
	report(before, head);
	const minutes = Number(step.match(/^follow(\d+)$/)?.[1]);
	const result = minutes
		? await memory(minutes, (text) => report(before, `${head} ${text}`))
		: step === "inputs"
			? await inputs()
			: step === "engine"
				? await engine()
				: await firstList();
	const results = [...before, [step, result] as [string, Result]];
	sessionStorage.setItem(kept, JSON.stringify(results));
	await fetch("/result", {
		method: "POST",
		body: JSON.stringify({ step, browser: navigator.userAgent, result }),
	});
	report(results, head);
	query.set("step", String(place + 1));
	const following = steps[place + 1];
	// The first part of the address is the line the server plays (web/measure-state.ts).
	const line = ["slow", "plain"].includes(following) ? following : "fast";
	window.location.replace(`/${line}/measure.html?${query}`);
}

run().catch((error) => {
	report([], `Failed: ${error}`);
	void fetch("/result", {
		method: "POST",
		body: JSON.stringify({ step: steps[place], failed: String(error) }),
	});
});
