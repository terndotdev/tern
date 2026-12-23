import { expect, test, vi } from "vitest";
import { takePairingCode } from "./auth";

test("removes a pairing link's credentials from the current history entry", () => {
	const history = { replaceState: vi.fn() };
	const url = new URL(
		"https://localhost/pair?token=fake-query&other=value#token=fake-fragment",
	);
	expect(takePairingCode(url, history)).toBe("fake-fragment");
	expect(history.replaceState).toHaveBeenCalledExactlyOnceWith(
		null,
		"",
		"/pair?other=value",
	);
});
