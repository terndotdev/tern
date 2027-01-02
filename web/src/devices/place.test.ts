import { expect, test } from "vitest";
import { placeOn } from "./place";

const box = { left: 100, top: 50, width: 200, height: 400 };

test("a pointer is where it is on the picture, however large that is drawn", () => {
	expect(placeOn(box, { clientX: 100, clientY: 50 })).toEqual({ x: 0, y: 0 });
	expect(placeOn(box, { clientX: 150, clientY: 350 })).toEqual({
		x: 0.25,
		y: 0.75,
	});
	expect(placeOn(box, { clientX: 300, clientY: 450 })).toEqual({ x: 1, y: 1 });
});

test("a drag that leaves the picture stops at its edge", () => {
	expect(placeOn(box, { clientX: 20, clientY: 250 })).toEqual({ x: 0, y: 0.5 });
	expect(placeOn(box, { clientX: 900, clientY: -3 })).toEqual({ x: 1, y: 0 });
});

test("a picture without room is touched nowhere", () => {
	const none = { ...box, width: 0 };
	expect(placeOn(none, { clientX: 100, clientY: 50 })).toBeUndefined();
});
