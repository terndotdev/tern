import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ConnectionError, sessionKey } from "./auth";
import { ORCHESTRATION_PROTOCOL_VERSION } from "./protocol/generated";

/**
 * How long a test waits for what must come. It only stops a test that hangs, so it is far more
 * than a slow computer needs.
 */
const patience = 60_000;
vi.setConfig({ testTimeout: patience });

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
	await vi.waitFor(() => expect(deletedCaches).toEqual(["tern-shell-1"]), {
		timeout: patience,
	});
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

const pairAnew = async (code: string, signal = new AbortController().signal) =>
	(await import("./session")).pairAnew(code, signal);

const storedToken = () => JSON.parse(stored.get(sessionKey) ?? "null")?.token;

/**
 * A server that grants the token `new-<code>` once `answer(code)` is called, each code once.
 * `ended` holds the tokens of the sessions it was asked to end.
 */
function server(end = async (): Promise<unknown> => ({})) {
	vi.stubGlobal("document", { querySelector: () => null });
	const ended: string[] = [];
	const answers = new Map<string, () => void>();
	const spent = new Set<string>();
	vi.stubGlobal("fetch", (path: string, init: RequestInit) => {
		if (path === "/.well-known/tern/environment") {
			return Promise.resolve(
				Response.json({
					environmentId: "fake",
					orchestrationProtocolVersion: ORCHESTRATION_PROTOCOL_VERSION,
				}),
			);
		}
		if (path === "/api/auth/session/revoke") {
			const { Authorization } = init.headers as Record<string, string>;
			ended.push(Authorization.replace("Bearer ", ""));
			return end();
		}
		const code = (init.body as URLSearchParams).get("subject_token") ?? "";
		const refused = spent.has(code);
		spent.add(code);
		// It goes on when the request is aborted, as an answer already on its way does.
		return new Promise((resolve) => {
			answers.set(code, () =>
				resolve(
					refused
						? new Response(null, { status: 401 })
						: Response.json({
								token_type: "Bearer",
								access_token: `new-${code}`,
								scope: "orchestration:read",
							}),
				),
			);
		});
	});
	async function answer(code: string) {
		await vi.waitFor(() => expect(answers.has(code)).toBe(true), {
			timeout: patience,
		});
		answers.get(code)?.();
		answers.delete(code);
	}
	return { ended, answer };
}

test("pairing anew ends the session it replaces, once the new one is stored", async () => {
	const storedAtEnd: string[] = [];
	const { ended, answer } = server(async () => {
		storedAtEnd.push(storedToken());
		throw new TypeError("offline");
	});
	const paired = pairAnew("a");
	await answer("a");
	expect(await paired).toEqual({
		token: "new-a",
		canOperate: false,
		stored: stored.get(sessionKey),
		error: null,
	});
	expect(ended).toEqual(["fake-token"]);
	expect(storedAtEnd).toEqual(["new-a"]);
	expect(storedToken()).toBe("new-a");
});

test("does not wait for the server to end the old session", async () => {
	const { answer } = server(() => new Promise(() => {}));
	const paired = pairAnew("a");
	await answer("a");
	expect(await paired).toMatchObject({ token: "new-a" });
});

test("ends the token an older build stored alone, and nothing on a first pairing", async () => {
	const { ended, answer } = server();
	stored.set(sessionKey, "older-token");
	const older = pairAnew("a");
	await answer("a");
	await older;
	expect(ended).toEqual(["older-token"]);
	stored.delete(sessionKey);
	const first = pairAnew("b");
	await answer("b");
	await first;
	expect(ended).toEqual(["older-token"]);
	expect(storedToken()).toBe("new-b");
});

test.each([
	["the one replaced by it", true],
	["another tab's", false],
])(
	"a pairing that answers after the newer one ends its own session alone: %s",
	async (_name, aborted) => {
		const { ended, answer } = server();
		const older = new AbortController();
		const first = pairAnew("a", older.signal);
		const second = pairAnew("b");
		if (aborted) older.abort();
		await answer("b");
		expect(await second).toMatchObject({ token: "new-b" });
		await answer("a");
		expect(await first).toBeNull();
		expect(ended).toEqual(["fake-token", "new-a"]);
		expect(storedToken()).toBe("new-b");
	},
);

test("a replaced pairing that answers first ends its own session and stores nothing", async () => {
	const { ended, answer } = server();
	const older = new AbortController();
	const first = pairAnew("a", older.signal);
	older.abort();
	const second = pairAnew("b");
	await answer("a");
	expect(await first).toBeNull();
	expect(ended).toEqual(["new-a"]);
	expect(storedToken()).toBe("fake-token");
	await answer("b");
	expect(await second).toMatchObject({ token: "new-b" });
	expect(ended).toEqual(["new-a", "fake-token"]);
});

test("keeps the old session and ends the new one when it cannot be stored", async () => {
	const { ended, answer } = server();
	vi.stubGlobal("localStorage", {
		...localStorage,
		setItem: () => {
			throw new Error("full");
		},
	});
	const paired = pairAnew("a");
	await answer("a");
	await expect(paired).rejects.toEqual(
		new ConnectionError("storageUnavailable"),
	);
	expect(ended).toEqual(["new-a"]);
	expect(storedToken()).toBe("fake-token");
});

test("a code opened twice ends the old session once and never the new one", async () => {
	const { ended, answer } = server();
	const first = pairAnew("a");
	await answer("a");
	await first;
	const second = pairAnew("a");
	await answer("a");
	await expect(second).rejects.toEqual(new ConnectionError("expiredCode"));
	expect(ended).toEqual(["fake-token"]);
	expect(storedToken()).toBe("new-a");
});

test("does not end the session when the server grants the same token again", async () => {
	const { ended, answer } = server();
	stored.set(sessionKey, JSON.stringify({ token: "new-a" }));
	const paired = pairAnew("a");
	await answer("a");
	await paired;
	expect(ended).toEqual([]);
	expect(storedToken()).toBe("new-a");
});

test("a replaced pairing does not end the session that is stored now", async () => {
	const { ended, answer } = server();
	const replaced = new AbortController();
	const paired = pairAnew("a", replaced.signal);
	replaced.abort();
	stored.set(sessionKey, JSON.stringify({ token: "new-a" }));
	await answer("a");
	expect(await paired).toBeNull();
	expect(ended).toEqual([]);
	expect(storedToken()).toBe("new-a");
});
