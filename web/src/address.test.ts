import { expect, test } from "vitest";
import { addressOf, placeAt } from "./address";

test("every thread has an address that opens it again and that the server answers", () => {
	for (const thread of [
		"bea70594-8990-4549-a7cb-087e1a76c0c1",
		"mcp:launch:0a1b2c3d",
		"a_b",
		"a/b?c#d",
		"_3A",
		"스레드 1",
	]) {
		const address = addressOf({ screen: "thread", thread });
		// The paths `is_navigation` in crates/server/src/own/web_client.rs lets through.
		expect(address).toMatch(/^\/threads\/[A-Za-z0-9_-]+$/);
		expect(placeAt(address)).toEqual({ screen: "thread", thread });
	}
});

test("an id that needs no escape stays readable in the address", () => {
	expect(addressOf({ screen: "thread", thread: "bea70594-8990" })).toBe(
		"/threads/bea70594-8990",
	);
});

test("an address no screen has shows the list", () => {
	for (const path of [
		"/",
		"/pair",
		"/settings",
		"/threads",
		"/threads/",
		"/threads/a/b",
		// No escape, half an escape, and bytes that are no text.
		"/threads/_",
		"/threads/a_3",
		"/threads/_FF",
		// An escape of a letter that needs none would give a thread a second address.
		"/threads/_61",
	]) {
		expect(placeAt(path)).toEqual({ screen: "list" });
	}
});
