import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { sessionKey } from "./auth";

const stored = new Map<string, string>();
const deletedCaches: string[] = [];

beforeEach(() => {
	stored.clear();
	deletedCaches.length = 0;
	const caches = {
		keys: async () => ["tern-shell-1", "other"],
		delete: async (name: string) => deletedCaches.push(name),
	};
	vi.stubGlobal("window", { isSecureContext: true, caches });
	vi.stubGlobal("location", { protocol: "https:" });
	vi.stubGlobal("caches", caches);
	vi.stubGlobal("navigator", {
		locks: { request: (_: string, run: () => Promise<void>) => run() },
	});
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => stored.get(key) ?? null,
		setItem: (key: string, value: string) => stored.set(key, value),
		removeItem: (key: string) => stored.delete(key),
	});
	stored.set(sessionKey, JSON.stringify({ token: "fake-token" }));
});
afterEach(() => vi.unstubAllGlobals());

// The module reads the page as it loads, so it is imported once the page is there.
const forget = async (token: string | null) =>
	(await import("./session")).forgetSession(token);

test("signing out has the server end the session of the token alone", async () => {
	const fetched = vi.fn(async (_path: string, _init: RequestInit) => ({}));
	vi.stubGlobal("fetch", fetched);
	await forget("fake-token");
	expect(fetched).toHaveBeenCalledExactlyOnceWith(
		"/api/auth/session/revoke",
		expect.objectContaining({
			method: "POST",
			headers: { Authorization: "Bearer fake-token" },
			keepalive: true,
		}),
	);
	expect(fetched.mock.calls[0][1].body).toBeUndefined();
	expect(stored.has(sessionKey)).toBe(false);
	await vi.waitFor(() => expect(deletedCaches).toEqual(["tern-shell-1"]));
});

test("signs out at once while the server does not answer, and a late failure leaves a new session", async () => {
	let fail = (_error: Error) => {};
	vi.stubGlobal(
		"fetch",
		() =>
			new Promise((_, reject) => {
				fail = reject;
			}),
	);
	await forget("fake-token");
	expect(stored.has(sessionKey)).toBe(false);
	stored.set(sessionKey, "paired meanwhile");
	// A failure nobody handles would fail this test.
	fail(new TypeError("offline"));
	await new Promise((resolve) => setTimeout(resolve));
	expect(stored.get(sessionKey)).toBe("paired meanwhile");
});

test("a browser that has no session tells the server nothing", async () => {
	const fetched = vi.fn();
	vi.stubGlobal("fetch", fetched);
	await forget(null);
	expect(fetched).not.toHaveBeenCalled();
	expect(stored.has(sessionKey)).toBe(false);
});
