import { useCallback, useEffect, useRef, useState } from "react";
import type { VirtuosoHandle } from "react-virtuoso";

/** How close to the end still counts as being there, for who comes down to it. */
const near = 56;
/** How long a list may take to go up once a wheel or a finger does. Safari takes its time. */
const upLasts = 500;
/** How long after it grew or shrank the list may still move by itself. */
const settles = 300;
/** How far a finger turns back before it means to, as it never goes quite straight. */
const slip = 8;

/** Where a list is scrolled to, how high it is, and how much of it shows. */
export type Spot = { top: number; height: number; room: number };

/** How far a list is from its end. Safari pulls a list past its ends and back: that is none. */
export function untilEnd({ top, height, room }: Spot) {
	const last = Math.max(0, height - room);
	return last - Math.min(last, Math.max(0, top));
}

/**
 * What moves a list: a wheel or a finger that goes `up`, some other way of the `user`, or the
 * list `itself` as its rows are measured.
 */
export type Mover = "up" | "user" | "itself";

/**
 * Whether the list follows its end after it went from `last` to `now`. Who scrolls up reads, also
 * a little above the end. `goesUp` says that the wheel or the finger went up last. Coming closer
 * to the end is then not their doing: Virtuoso takes what an answer grows by while they scroll up
 * for something above them, and moves the list down by as much.
 */
export function follows(
	following: boolean,
	last: Spot,
	now: Spot,
	mover: Mover,
	goesUp = false,
) {
	if (mover === "up") return false;
	const rest = untilEnd(now);
	// Nobody can come closer, so a push further down or a bounce back leaves nothing. A list
	// that is low for a moment while it is measured takes no reader with it.
	if (rest <= 1) return following || mover === "user";
	const top = now.height - now.room - rest;
	const before = last.height - last.room - untilEnd(last);
	if (top < before && mover === "user") return false;
	return following || (!goesUp && rest <= near && top > before);
}

/** Whether what is under the pointer scrolls up in itself, and leaves `list` where it is. */
function takesUp(target: EventTarget | null, list: HTMLElement) {
	let element = target instanceof Element ? target : null;
	for (; element && element !== list; element = element.parentElement)
		if (element.scrollTop > 0) return true;
	return false;
}

/**
 * Keeps a list at its end as it grows, until the user scrolls up, and again once they are back.
 *
 * The list's own `followOutput` follows only from the very end. Rows that arrive while it still
 * measures the ones before find it a little above, as in Safari, and it stopped there for good.
 */
export function useFollow() {
	const list = useRef<VirtuosoHandle>(null);
	const scroller = useRef<HTMLElement>(null);
	const following = useRef(true);
	const last = useRef<Spot>({ top: 0, height: 0, room: 0 });
	/** A finger is on the list, which then stays where the finger has it. */
	const held = useRef(false);
	/** Which way the wheel or the finger went last, and when it was up. */
	const goesUp = useRef(false);
	const wentUpAt = useRef(Number.NEGATIVE_INFINITY);
	const changedAt = useRef(Number.NEGATIVE_INFINITY);
	const settled = useRef<ReturnType<typeof setTimeout>>(undefined);
	const [atEnd, setAtEnd] = useState(true);

	// The keys and the scrollbar take the list either way, whatever the wheel did before.
	useEffect(() => {
		const other = () => {
			goesUp.current = false;
		};
		window.addEventListener("keydown", other);
		window.addEventListener("mousedown", other);
		return () => {
			window.removeEventListener("keydown", other);
			window.removeEventListener("mousedown", other);
		};
	}, []);

	const toEnd = useCallback(() => {
		following.current = true;
		goesUp.current = false;
		// Past what follows the last row too, which no row's index reaches.
		list.current?.scrollTo({ top: Number.MAX_SAFE_INTEGER });
	}, []);

	/** Sees where the list is now. `by` says what moved it, where the caller knows. */
	const look = useCallback((by?: Mover) => {
		if (!scroller.current) return;
		const { scrollTop, scrollHeight, clientHeight } = scroller.current;
		const now = { top: scrollTop, height: scrollHeight, room: clientHeight };
		const { height, room } = last.current;
		const time = performance.now();
		if (now.height !== height || now.room !== room) changedAt.current = time;
		// The keys and the scrollbar tell nothing of themselves, but move a list at rest.
		const mover =
			by ??
			(time - wentUpAt.current < upLasts
				? "up"
				: time - changedAt.current > settles
					? "user"
					: "itself");
		following.current = follows(
			following.current,
			last.current,
			now,
			mover,
			goesUp.current,
		);
		last.current = now;
		setAtEnd(untilEnd(now) <= near);
	}, []);

	/** Looks once more when nothing moves the list any longer. Until then it may only seem so. */
	const lookAfter = useCallback(
		(time: number) => {
			clearTimeout(settled.current);
			settled.current = setTimeout(() => look(), time + 50);
		},
		[look],
	);

	/** The list grew, has more or less room, or was let go of. */
	const changed = useCallback(() => {
		const keep = () => {
			if (following.current && !held.current) toEnd();
		};
		changedAt.current = performance.now();
		keep();
		// The page has the new height with the next frame, and no scroll may come with it.
		requestAnimationFrame(() => {
			look();
			if (untilEnd(last.current) > 1) keep();
		});
		// What is left of it may be all in sight, which nobody can scroll to the end of.
		lookAfter(settles);
	}, [look, lookAfter, toEnd]);

	const scrollerRef = useCallback(
		(element: HTMLElement | Window | null) => {
			held.current = false;
			scroller.current = element instanceof HTMLElement ? element : null;
			const list = scroller.current;
			if (!list) return;
			const passive = { passive: true };
			/** Where the finger was last, but for a slip, and whether it takes the list up. */
			let finger = 0;
			let fingerUp: boolean | undefined;
			const go = (up: boolean, target: EventTarget | null) => {
				// The list may be up there by now, as browsers scroll before they say so.
				if (
					up &&
					(list.scrollHeight <= list.clientHeight || takesUp(target, list))
				)
					return;
				goesUp.current = up;
				wentUpAt.current = up ? performance.now() : Number.NEGATIVE_INFINITY;
				if (!up) return;
				following.current = false;
				// What is under the pointer may have taken it after all, and the list is at its end.
				lookAfter(upLasts);
			};
			const letGo = (event: Event) => {
				if ((event as TouchEvent).touches.length) return;
				held.current = false;
				look(wentUpAt.current < 0 ? "user" : undefined);
				changed();
			};
			list.addEventListener("scroll", () => look(), passive);
			list.addEventListener(
				"wheel",
				({ deltaY, target }) => {
					if (deltaY) go(deltaY < 0, target);
					look(deltaY > 0 ? "user" : undefined);
				},
				passive,
			);
			list.addEventListener(
				"touchstart",
				({ target, touches }) => {
					held.current = true;
					finger = touches[0].clientY;
					fingerUp = undefined;
					// On what was touched: the list may take that row out meanwhile, and its events
					// no longer reach the list then.
					target?.addEventListener("touchend", letGo, passive);
					target?.addEventListener("touchcancel", letGo, passive);
				},
				passive,
			);
			list.addEventListener(
				"touchmove",
				({ target, touches }) => {
					// A finger that goes down the screen takes the list up.
					const moved = touches[0].clientY - finger;
					const up = moved > 0;
					if (!moved || (up !== fingerUp && Math.abs(moved) < slip)) return;
					fingerUp = up;
					finger += moved;
					go(up, target);
				},
				passive,
			);
			// Not within the callback: what it changes there, Safari reports as an error.
			new ResizeObserver(() => requestAnimationFrame(changed)).observe(list);
		},
		[changed, look, lookAfter],
	);

	return {
		atEnd,
		toEnd,
		/** What the list takes. */
		props: {
			ref: list,
			scrollerRef,
			followOutput: () =>
				following.current && !held.current ? ("auto" as const) : false,
			totalListHeightChanged: changed,
		},
	};
}
