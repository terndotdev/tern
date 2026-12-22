import { expect, test } from "vitest";
import { isServer, locale } from "./status";

test("Korean language tags select Korean, with English as the fallback", () => {
	expect(locale("ko-KR")).toBe("ko");
	expect(locale("ko")).toBe("ko");
	expect(locale("en-GB")).toBe("en");
	expect(locale("fr")).toBe("en");
});

test("only a descriptor with an environment ID identifies a server", () => {
	expect(isServer({ environmentId: "local", label: "Test" })).toBe(true);
	for (const value of [
		null,
		{},
		{ environmentId: "" },
		{ environmentId: 42 },
		"OK",
	]) {
		expect(isServer(value)).toBe(false);
	}
});
