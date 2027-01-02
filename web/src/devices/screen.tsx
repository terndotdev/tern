import { Loader } from "lucide-react";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Button } from "../controls/button";
import { cx } from "../controls/classes";
import type { Props } from "./device-screen";
import type { Feed, Size } from "./feed";
import { Frame, Notice } from "./frame";
import { endWord, PressedKeys, TypedKeys } from "./key-target";
import { type Phase, play } from "./player";
import { useTouch } from "./touch";

/** How a frame lies in the picture, whose width and height `cqw` and `cqh` count in. */
const sideways = cx(
	"top-1/2 left-1/2 h-[100cqw] w-[100cqh] max-w-none -translate-1/2",
);
const turns = {
	0: cx("size-full"),
	90: cx(sideways, "rotate-90"),
	[-90]: cx(sideways, "-rotate-90"),
	180: cx("size-full rotate-180"),
};

function followVisibility(changed: () => void) {
	document.addEventListener("visibilitychange", changed);
	return () => document.removeEventListener("visibilitychange", changed);
}

/** How the picture of a feed is doing. */
type Shown = { feed: Feed; phase: Phase; size?: Size };

/**
 * The picture of a device and what takes the input on it. Only `device-screen.tsx` loads this
 * module, and only once a screen shows.
 */
export function Screen({
	feed,
	platform,
	name,
	degrees = 0,
	size,
	corners,
	input,
	lost = false,
	text,
}: Props) {
	const canvas = useRef<HTMLCanvasElement>(null);
	const simulator = useRef<HTMLDivElement>(null);
	const emulator = useRef<HTMLTextAreaElement>(null);
	const after = useRef<HTMLSpanElement>(null);
	const [tries, setTries] = useState(0);
	const fresh: Shown = { feed, phase: "starting" };
	const [last, setShown] = useState(fresh);
	// The picture of another feed is of another screen.
	const shown = last.feed === feed ? last : fresh;
	const visible = useSyncExternalStore(
		followVisibility,
		() => document.visibilityState === "visible",
	);

	// A page out of sight draws nothing, and the browser may take its decoder away. So its video
	// stops, as the desktop's does, and the last picture stays until the next one.
	// biome-ignore lint/correctness/useExhaustiveDependencies: `tries` starts it once more
	useEffect(() => {
		if (!visible || !canvas.current) return;
		return play(canvas.current, feed, (phase, size) =>
			setShown((last) => ({
				feed,
				phase,
				size: size ?? (last.feed === feed ? last.size : undefined),
			})),
		);
	}, [feed, visible, tries]);

	// What the user cannot see they cannot touch.
	const takes = shown.phase === "live" && visible && !lost;
	const taking = takes ? input : undefined;
	const touch = useTouch(taking, degrees, shown.size);
	const keys = {
		input: taking,
		label: text.screen(name),
		leave: () => after.current?.focus(),
	};
	function focus() {
		// The finger may go to another field of the device, where the word so far is not.
		if (emulator.current) endWord(emulator.current);
		const target = platform === "ios" ? simulator : emulator;
		target.current?.focus({ preventScroll: true });
	}

	const frame = { degrees, corners, size: shown.size ?? size };
	if (shown.phase === "broken" || shown.phase === "unsupported")
		return (
			<Frame {...frame} ground="muted">
				<Notice
					role="alert"
					action={
						shown.phase === "broken" && (
							<Button
								onClick={() => {
									setShown(fresh);
									setTries(tries + 1);
								}}
							>
								{text.retry}
							</Button>
						)
					}
				>
					{text[shown.phase]}
				</Notice>
			</Frame>
		);
	const starting = !shown.size && !lost;
	const note = lost
		? text.lost
		: shown.size && shown.phase === "waiting" && text.waiting;
	return (
		<section aria-label={name} className="relative size-full">
			<Frame {...frame} ground={shown.size ? undefined : "off"}>
				{/* biome-ignore lint/a11y/noStaticElementInteractions: what takes the keys in it has the role */}
				<div
					className="relative size-full touch-none rounded-[inherit] select-none [-webkit-touch-callout:none] has-focus-visible:after:pointer-events-none has-focus-visible:after:absolute has-focus-visible:after:inset-0 has-focus-visible:after:rounded-[inherit] has-focus-visible:after:inset-ring-2 has-focus-visible:after:inset-ring-ring"
					{...touch}
					onPointerDown={(event) => {
						touch.onPointerDown(event);
						if (taking) focus();
					}}
					// It would take the focus away again, or begin to select.
					onMouseDown={(event) => event.preventDefault()}
				>
					<canvas
						ref={canvas}
						className={cx(
							"absolute",
							turns[degrees],
							!shown.size && "invisible",
						)}
					/>
					{platform === "ios" ? (
						<PressedKeys target={simulator} {...keys} />
					) : (
						<TypedKeys target={emulator} {...keys} />
					)}
				</div>
				{starting && (
					<Loader
						size={16}
						className="absolute inset-0 m-auto text-muted-foreground motion-safe:animate-spin"
					/>
				)}
			</Frame>
			{/* Where the focus goes from the device, whose Tab is its own. */}
			<span ref={after} tabIndex={-1} className="sr-only">
				{text.outside(name)}
			</span>
			<div
				role="status"
				className="pointer-events-none absolute inset-x-0 bottom-0 flex justify-center p-2"
			>
				{starting && <span className="sr-only">{text.starting}</span>}
				{note && (
					<p className="rounded-md border border-border bg-background px-2 py-1 text-center text-xs text-muted-foreground">
						{note}
					</p>
				)}
			</div>
		</section>
	);
}
