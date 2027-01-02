import type { Turn } from "./feed";

/** A stage of a touch. A `cancel` is an end that the user did not make, such as a lost pointer. */
export type Phase = "begin" | "move" | "end" | "cancel";

export type Touch = {
	phase: Phase;
	/** Where on the picture as it shows, each from 0 at the top left to 1. */
	x: number;
	y: number;
	/** How far the picture is turned there, for `device::frame_point`. */
	degrees: Turn;
};

/** The keys held with another. Command is never one, as its keys are the browser's. */
export type Modifiers = { control: boolean; shift: boolean; alt: boolean };

/** What takes the user's input to a device. */
export type Input = {
	/** One finger. Each `begin` has an `end` or a `cancel` after it, before the next one. */
	touch(touch: Touch): void;
	/**
	 * A key that was pressed, by the name the desktop has for it: `a`, `1`, `?`, `enter` or `left`.
	 * `typed` is what the keyboard typed by it, such as `ㅎ`. The browser does not tell a page which
	 * language the user types in, and this is all there is to tell a simulator it by. Says whether
	 * the device has such a key. One it has not stays the browser's.
	 */
	key(name: string, held: Modifiers, typed: string): boolean;
	/** What an input method or the letters of a keyboard made, for a device that takes text. */
	text(text: string): void;
	/** Text from the clipboard, as it is there. */
	paste(text: string): void;
};
