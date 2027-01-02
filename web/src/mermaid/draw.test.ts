import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Diagram } from "./draw";
import { palette } from "./fake";

/** Stands in for the browser's, with what the module does in it. */
class FakeWorker {
	static all: FakeWorker[] = [];
	static load: "ready" | "fails" | "stalls" = "ready";
	onmessage?: (event: { data: unknown }) => void;
	onerror?: (event: { message: string }) => void;
	asked: string[] = [];
	terminate = vi.fn();

	constructor() {
		FakeWorker.all.push(this);
		const load = FakeWorker.load;
		queueMicrotask(() => {
			if (load === "ready") this.onmessage?.({ data: load });
			if (load === "fails") this.onerror?.({ message: "failed to fetch" });
		});
	}

	postMessage({ source }: Diagram) {
		this.asked.push(source);
		if (source === "endless") return;
		queueMicrotask(() => {
			if (source === "broken") this.onerror?.({ message: "unreachable" });
			else
				this.onmessage?.({ data: source === "prose" ? null : `<${source}>` });
		});
	}
}

let drawDiagram: typeof import("./draw").drawDiagram;

beforeEach(async () => {
	vi.useFakeTimers();
	vi.stubGlobal("Worker", FakeWorker);
	vi.spyOn(console, "error").mockImplementation(() => {});
	FakeWorker.all = [];
	FakeWorker.load = "ready";
	vi.resetModules();
	({ drawDiagram } = await import("./draw"));
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

it("loads nothing before the first diagram, and the module once for all", async () => {
	expect(FakeWorker.all).toHaveLength(0);
	const drawn = ["a", "prose", "b"].map((source) =>
		drawDiagram(source, palette),
	);
	expect(await Promise.all(drawn)).toEqual(["<a>", null, "<b>"]);
	expect(FakeWorker.all).toHaveLength(1);
	expect(vi.getTimerCount()).toBe(0);
});

it("goes on with the next diagram after one that made the module fail", async () => {
	const drawn = ["a", "broken", "b"].map((source) =>
		drawDiagram(source, palette),
	);
	expect(await Promise.all(drawn)).toEqual(["<a>", null, "<b>"]);
	const [failed, next] = FakeWorker.all;
	expect(failed.terminate).toHaveBeenCalledOnce();
	expect(next.asked).toEqual(["b"]);
});

it("gives up on a diagram that does not end", async () => {
	const endless = drawDiagram("endless", palette);
	const next = drawDiagram("b", palette);
	await vi.advanceTimersByTimeAsync(9_999);
	expect(FakeWorker.all[0].terminate).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(await endless).toBeNull();
	expect(FakeWorker.all[0].terminate).toHaveBeenCalledOnce();
	expect(await next).toBe("<b>");
});

it("loads the module again after it could not be loaded", async () => {
	FakeWorker.load = "fails";
	await expect(drawDiagram("a", palette)).rejects.toThrow("failed to fetch");
	expect(FakeWorker.all[0].terminate).toHaveBeenCalledOnce();
	FakeWorker.load = "ready";
	expect(await drawDiagram("a", palette)).toBe("<a>");
});

it("does not wait for ever for a module that stalls on its way", async () => {
	FakeWorker.load = "stalls";
	const stalled = expect(drawDiagram("a", palette)).rejects.toThrow("60 s");
	await vi.advanceTimersByTimeAsync(0);
	FakeWorker.load = "ready";
	const next = drawDiagram("b", palette);
	await vi.advanceTimersByTimeAsync(60_000);
	await stalled;
	expect(FakeWorker.all[0].terminate).toHaveBeenCalledOnce();
	expect(await next).toBe("<b>");
	expect(vi.getTimerCount()).toBe(0);
});
