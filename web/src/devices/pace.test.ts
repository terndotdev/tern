import { expect, test } from "vitest";
import { Pace } from "./pace";

test("a video begins at its first keyframe", () => {
	const pace = new Pace();
	expect(pace.next(false, 0)).toBe("skip");
	expect(pace.next(true, 0)).toBe("start");
	expect(pace.next(false, 1)).toBe("decode");
	expect(pace.next(true, 1)).toBe("decode");
});

test("frames that came too late are dropped as a whole, up to the next keyframe", () => {
	const pace = new Pace();
	pace.next(true, 0);
	// A page that was held up for a moment gets many at once and catches up by itself.
	expect(pace.next(false, 30)).toBe("decode");
	expect(pace.next(false, 31)).toBe("lose");
	// The queue is empty now, and what comes still builds on what was dropped.
	expect(pace.next(false, 0)).toBe("skip");
	expect(pace.next(true, 0)).toBe("start");
	expect(pace.next(false, 1)).toBe("decode");
});

test("a keyframe takes the place of what waits before it", () => {
	const pace = new Pace();
	pace.next(true, 0);
	expect(pace.next(true, 4)).toBe("decode");
	expect(pace.next(true, 5)).toBe("start");
	expect(pace.next(false, 1)).toBe("decode");
});

test("after the decoder failed, the next keyframe starts it over", () => {
	const pace = new Pace();
	pace.next(true, 0);
	pace.lose();
	expect(pace.next(false, 0)).toBe("skip");
	expect(pace.next(true, 0)).toBe("start");
});
