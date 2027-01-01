import { afterEach, expect, it, vi } from "vitest";
import type { wire$Call as Call, wire$Turn as Turn } from "./generated";

const call: Call = {
	number: 1,
	method: "orchestration.searchThreads",
	input: null,
};
const turn: Turn = { list: null, cards: [], calls: [call], wake: 0, left: [] };
const inputs: string[] = [];

// Stands in for the module, which takes nothing once it is free.
vi.mock("./pkg/tern_web.js", () => {
	let free = false;
	const input = (name: string) => () => {
		if (free) throw new Error("null pointer passed to rust");
		inputs.push(name);
		return JSON.stringify(name === "apply" ? turn : { ...turn, calls: [] });
	};
	class Desk {
		apply = input("apply");
		answer = input("answer");
		free = () => {
			free = true;
		};
	}
	return { default: vi.fn(), Desk };
});

afterEach(() => vi.unstubAllGlobals());

it("takes nothing once it is closed, as an answer that comes late", async () => {
	vi.stubGlobal("window", { location: { origin: "http://server.example" } });
	const { Desk } = await import("./desk");
	const asked: Call[] = [];
	const desk = new Desk((call) => asked.push(call));
	desk.ask({ kind: "connected" });
	desk.answer(asked[0], { matches: [] });
	expect(inputs).toEqual(["apply", "answer"]);
	desk.close();
	desk.answer(asked[0]);
	desk.ask({ kind: "disconnected", reason: "closed" });
	expect(inputs).toHaveLength(2);
});
