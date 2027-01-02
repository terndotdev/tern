import {
	type MouseEvent,
	type PointerEvent,
	useLayoutEffect,
	useRef,
} from "react";
import type { Size, Turn } from "./feed";
import type { Input, Phase } from "./input";
import { apple } from "./keys";
import { placeOn } from "./place";

/** The finger on the device, and where it was last. */
type Finger = {
	pointer: number;
	byTouch: boolean;
	input: Input;
	degrees: Turn;
	x: number;
	y: number;
};

/**
 * What an element that the picture fills needs for the pointer to be a finger on the device.
 * `input` is there while the device takes any. Keep the same object between renders, as another one
 * takes the finger away, and so does a picture that turns or has another `size`.
 *
 * It is one finger, as on the desktop, whose shared code has a message for no second. Another that
 * comes down meanwhile does nothing, and the first goes on.
 */
export function useTouch(
	input: Input | undefined,
	degrees: Turn,
	size: Size | undefined,
) {
	const finger = useRef<Finger>(undefined);

	/** Tells of the finger, where `event` has it or where it was. */
	function tell(phase: Phase, event?: PointerEvent<HTMLElement>) {
		const held = finger.current;
		if (!held) return;
		const box = event?.currentTarget.getBoundingClientRect();
		Object.assign(held, box && event && placeOn(box, event));
		if (phase === "end" || phase === "cancel") finger.current = undefined;
		const { x, y, degrees } = held;
		held.input.touch({ phase, x, y, degrees });
	}
	const mine = (event: PointerEvent) =>
		finger.current?.pointer === event.pointerId;
	/** The finger went away without the user lifting it, so it lifts where it was. */
	const cancel = (event: PointerEvent) => {
		if (mine(event)) tell("cancel");
	};

	// Before the next event, which would be in the new place. A device goes on holding a finger that
	// nobody lifts, and a list under it would not move any more.
	// biome-ignore lint/correctness/useExhaustiveDependencies: `tell` reads only what is held
	useLayoutEffect(
		() => () => tell("cancel"),
		[input, degrees, size?.width, size?.height],
	);

	return {
		onPointerDown(event: PointerEvent<HTMLElement>) {
			// On a Mac, Control and a click open a menu.
			if (event.button !== 0 || (apple && event.ctrlKey)) return;
			const at = placeOn(event.currentTarget.getBoundingClientRect(), event);
			if (!input || !at || finger.current) return;
			// A drag goes on beside the picture and out of the window.
			event.currentTarget.setPointerCapture(event.pointerId);
			finger.current = {
				pointer: event.pointerId,
				byTouch: event.pointerType === "touch",
				input,
				degrees,
				...at,
			};
			tell("begin");
		},
		onPointerMove(event: PointerEvent<HTMLElement>) {
			if (!mine(event)) return;
			// Without the button it was let go where the page did not hear of it.
			tell(event.buttons & 1 ? "move" : "end", event);
		},
		onPointerUp(event: PointerEvent<HTMLElement>) {
			if (mine(event)) tell("end", event);
		},
		onPointerCancel: cancel,
		onLostPointerCapture: cancel,
		onContextMenu(event: MouseEvent) {
			// A finger that rests is for the device, also where the menu would come once it is gone.
			const { pointerType } =
				event.nativeEvent as Partial<globalThis.PointerEvent>;
			if (finger.current?.byTouch || pointerType === "touch")
				event.preventDefault();
			// The menu of a mouse takes the release with it.
			else tell("cancel");
		},
	};
}
