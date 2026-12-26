import { afterEach, beforeAll, expect, test, vi } from "vitest";

const origin = "https://tern.test";
let onFetch;

beforeAll(async () => {
	vi.stubGlobal("self", {
		location: new URL(origin),
		addEventListener(type, listener) {
			if (type === "fetch") onFetch = listener;
		},
	});
	await import("./sw.js");
	vi.unstubAllGlobals();
});

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

function navigate(path = "/") {
	const request = {
		url: origin + path,
		method: "GET",
		mode: "navigate",
		signal: new AbortController().signal,
	};
	const respondWith = vi.fn();
	onFetch({ request, respondWith });
	return respondWith.mock.calls[0]?.[0];
}

test("a stalled launch offers a retry that fetches the current entry", async () => {
	vi.useFakeTimers();
	vi.stubGlobal("navigator", { language: "ko-KR" });
	const current = new Response("<html>new build</html>", {
		headers: { "Content-Type": "text/html; charset=utf-8" },
	});
	const fetch = vi
		.fn()
		.mockImplementationOnce((request, { signal } = request) => {
			return new Promise((_, reject) => {
				signal.addEventListener("abort", () => reject(signal.reason));
			});
		})
		.mockResolvedValueOnce(current);
	vi.stubGlobal("fetch", fetch);

	const launch = navigate();
	const [request, init] = fetch.mock.calls[0];
	const signal = init?.signal ?? request.signal;
	await vi.advanceTimersByTimeAsync(5999);
	expect(signal.aborted).toBe(false);
	await vi.advanceTimersByTimeAsync(1);
	expect(signal.aborted).toBe(true);
	const fallback = await launch;
	expect(fallback.status).toBe(503);
	expect(fallback.headers.get("Cache-Control")).toBe("no-store");
	expect(await fallback.text()).toContain('<a href="/">다시 시도</a>');

	expect(await navigate()).toBe(current);
	expect(await current.text()).toContain("new build");
	expect(vi.getTimerCount()).toBe(0);
});

test("the same deadline covers a stall after the entry headers", async () => {
	vi.useFakeTimers();
	vi.stubGlobal("navigator", { language: "en-US" });
	vi.stubGlobal("fetch", async (_request, { signal }) => {
		const body = new ReadableStream({
			start(controller) {
				signal.addEventListener("abort", () => controller.error(signal.reason));
			},
		});
		return new Response(body, { headers: { "Content-Type": "text/html" } });
	});
	const launch = navigate("/projects/demo");
	await vi.advanceTimersByTimeAsync(6000);
	expect((await launch).status).toBe(503);
});

test("an immediate failure shows the localized page without waiting", async () => {
	vi.useFakeTimers();
	vi.stubGlobal("navigator", { language: "en-US" });
	vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("offline")));
	const fallback = await navigate("/index.html");
	expect(await fallback.text()).toContain('<a href="/">Try again</a>');
	expect(vi.getTimerCount()).toBe(0);
});

test("leaves server routes to the network", () => {
	expect(navigate("/api/example")).toBeUndefined();
});
