import { expect, test } from "vitest";
import { follows, type Mover, type Spot, untilEnd } from "./follow";

/** A list of 1,000 px with room for 400, so its last place is 600. */
const at = (top: number, size: Partial<Spot> = {}): Spot => ({
	top,
	height: 1000,
	room: 400,
	...size,
});

/** Whether the list follows after it went through `spots`, from its end. */
function after(spots: Spot[], mover: Mover = "user") {
	let following = true;
	for (const [index, spot] of spots.entries())
		following = follows(following, spots[index - 1] ?? at(600), spot, mover);
	return following;
}

test("a pull past the end and back goes on following", () => {
	// Safari's numbers on an iPhone: over the last place, and back to it.
	expect(after([at(620), at(645), at(615), at(600)])).toBe(true);
	expect(after([at(620), at(645), at(615), at(600)], "itself")).toBe(true);
	expect(untilEnd(at(645))).toBe(0);
});

test("a push further down at the end goes on following", () => {
	expect(after([at(600), at(600)])).toBe(true);
});

test("who scrolls up is left there, also right above the end", () => {
	expect(after([at(580)])).toBe(false);
	expect(after([at(580), at(300)])).toBe(false);
	// An answer that goes on moves nothing, and no longer starts to follow.
	expect(after([at(580), at(580, { height: 1400 })])).toBe(false);
});

test("who scrolled up is not taken back by the list coming closer to its end", () => {
	// Measured on an iPhone: 96 px up, and then the list moved itself down by 78.
	const up = at(504);
	for (const mover of ["itself", "user"] as const) {
		expect(follows(false, up, at(582), mover, true)).toBe(false);
		expect(follows(false, up, at(582), mover)).toBe(true);
	}
	// At the very end there is nothing left to read.
	expect(follows(false, up, at(600), "user", true)).toBe(true);
});

test("a wheel or a finger that goes up stops it before the list has moved", () => {
	expect(after([at(600)], "up")).toBe(false);
	// Also while an answer makes the list higher.
	expect(after([at(600, { height: 1300 })], "up")).toBe(false);
});

test("a pull past the top and back does not count as coming down", () => {
	expect(after([at(20), at(-30), at(0)])).toBe(false);
});

test("who comes back down to the end is followed again", () => {
	expect(after([at(300), at(500)])).toBe(false);
	expect(after([at(300), at(560)])).toBe(true);
});

test("a list that its rows or its room move up goes on following", () => {
	// Rows turn out lower than estimated for a moment, which leaves the list far up.
	expect(after([at(200)], "itself")).toBe(true);
	expect(after([at(450, { height: 900 })], "itself")).toBe(true);
	// The composer grows a line, and gives it back.
	expect(after([at(600, { room: 350 }), at(600)], "itself")).toBe(true);
	expect(after([at(600, { height: 1300 })], "itself")).toBe(true);
});

test("a reader stays where they are as the list is low for a moment", () => {
	const reading = follows(true, at(600), at(300), "user");
	const low = follows(reading, at(300), at(0, { height: 380 }), "itself");
	expect(
		follows(low, at(0, { height: 380 }), at(0, { height: 1400 }), "itself"),
	).toBe(false);
});

test("a list that fits is always at its end", () => {
	expect(follows(false, at(300), at(0, { height: 300 }), "user")).toBe(true);
	expect(after([at(0, { height: 300 })])).toBe(true);
});
