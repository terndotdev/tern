import type { Terminal } from "@xterm/xterm";

/**
 * Has a finger do what xterm.js knows only a mouse to do. Drawn over `terminal` it is the wheel:
 * it moves through what scrolled off, or the program hears of it if it asked to or has the whole
 * screen. A tap brings up the keyboard. Returns how to stop.
 */
export function followTouch(terminal: Terminal, host: HTMLElement) {
	const stop = new AbortController();
	const { signal } = stop;
	/** Where the finger was, and how much of a line it has moved since the last whole one. */
	let last: { y: number; time: number } | undefined;
	let rest = 0;
	/** In px a millisecond. */
	let speed = 0;
	let gliding = false;
	let tap = false;
	let frame = 0;

	/** Moves by `way` px, down into the history where it is more than 0. */
	function scroll(way: number, at: { clientX: number; clientY: number }) {
		const screen = host.querySelector<HTMLElement>(".xterm-screen");
		if (!screen) return;
		rest += way / (screen.clientHeight / terminal.rows);
		const lines = Math.trunc(rest);
		rest -= lines;
		if (!lines) return;
		if (!programScrolls()) {
			terminal.scrollLines(-lines);
			return;
		}
		// xterm.js makes of the wheel what the program reads, a step for each event.
		for (let step = 0; step < Math.abs(lines); step++)
			screen.dispatchEvent(
				new WheelEvent("wheel", {
					bubbles: true,
					cancelable: true,
					deltaMode: WheelEvent.DOM_DELTA_LINE,
					deltaY: -Math.sign(lines),
					clientX: at.clientX,
					clientY: at.clientY,
				}),
			);
	}
	function programScrolls() {
		return (
			terminal.modes.mouseTrackingMode !== "none" ||
			terminal.buffer.active.type === "alternate"
		);
	}

	host.addEventListener(
		"touchstart",
		({ touches, timeStamp }) => {
			cancelAnimationFrame(frame);
			// A finger that stops the lines is no tap.
			tap = !gliding && touches.length === 1;
			gliding = false;
			rest = 0;
			speed = 0;
			// Two fingers zoom the page.
			last =
				touches.length === 1
					? { y: touches[0].clientY, time: timeStamp }
					: undefined;
		},
		{ signal, passive: true },
	);
	host.addEventListener(
		"touchmove",
		(event) => {
			const [finger] = event.touches;
			tap = false;
			if (!last || event.touches.length !== 1) return;
			// The page does not move, and no click comes of it.
			if (event.cancelable) event.preventDefault();
			const way = finger.clientY - last.y;
			speed = way / Math.max(1, event.timeStamp - last.time);
			last = { y: finger.clientY, time: event.timeStamp };
			scroll(way, finger);
		},
		{ signal, passive: false },
	);
	host.addEventListener(
		"touchend",
		(event) => {
			const from = last;
			last = undefined;
			if (tap) {
				// xterm.js waits for the mouse events that a browser makes of a tap, which Safari
				// of iOS 18 does not do here. A program that asked for the mouse needs them.
				if (terminal.modes.mouseTrackingMode === "none") event.preventDefault();
				terminal.focus();
				return;
			}
			// A finger that rested before it left throws nothing.
			if (!from || programScrolls() || event.timeStamp - from.time > 50) return;
			const at = { clientX: 0, clientY: from.y };
			let time = performance.now();
			function glide(now: number) {
				const passed = Math.max(0, now - time);
				time = now;
				scroll(speed * passed, at);
				// As fast as Safari's own scrolling slows down.
				speed *= 0.998 ** passed;
				gliding = Math.abs(speed) > 0.05;
				if (gliding) frame = requestAnimationFrame(glide);
			}
			gliding = true;
			frame = requestAnimationFrame(glide);
		},
		{ signal },
	);
	return () => {
		cancelAnimationFrame(frame);
		stop.abort();
	};
}
