import type { Feed, Piece, Size } from "./feed";
import { Pace } from "./pace";

/**
 * `starting` is before the first picture of a feed that is followed from now on, and `waiting` is
 * without a new one for longer than that takes. `broken` has given up, and `unsupported` is a video
 * that this browser has no decoder for.
 */
export type Phase = "starting" | "waiting" | "live" | "broken" | "unsupported";

/** How long a picture may take to come before it counts as waiting, in ms. */
const patience = 1_000;
/** So many failures of the decoder are no accident any more. */
const mostFailures = 3;
/** After so many pictures the failures before them count no more. */
const recovered = 30;
/** As the decoder asks for a time of each frame, which nobody reads. In microseconds. */
const frameTime = 16_667;

/** What the browser calls the kind of H.264 that an avcC record describes. */
function codecOf(description: Uint8Array) {
	const kind = Array.from(description.subarray(1, 4), (byte) =>
		byte.toString(16).padStart(2, "0"),
	);
	return `avc1.${kind.join("")}`;
}

/**
 * Draws `feed` on `canvas` as it comes, the newest picture at each frame of the browser. `tell`
 * hears how that goes, each time it changes, and with a picture the size of that. Returns how to
 * stop, which leaves the last picture on the canvas.
 */
export function play(
	canvas: HTMLCanvasElement,
	feed: Feed,
	tell: (phase: Phase, size?: Size) => void,
): () => void {
	const context = canvas.getContext("2d", { alpha: false });
	if (!context) {
		tell("broken");
		return () => {};
	}
	const pace = new Pace();
	const stopListening = new AbortController();
	let config: VideoDecoderConfig | undefined;
	let decoder: VideoDecoder | undefined;
	/** The one picture that waits to be drawn. */
	let newest: VideoFrame | undefined;
	let drawing = 0;
	let late: ReturnType<typeof setTimeout> | undefined;
	let failures = 0;
	let drawn = 0;
	let time = 0;
	let said: Phase | undefined;
	/** The size that `tell` heard. */
	let sized: Size | undefined;
	let over = false;
	let unfollow: (() => void) | undefined;

	function stop() {
		over = true;
		unfollow?.();
		stopListening.abort();
		clearTimeout(late);
		close();
	}
	function say(phase: Phase, size?: Size) {
		if (phase === said && !size) return;
		said = phase;
		tell(phase, size);
	}
	function giveUp(phase: Phase) {
		stop();
		say(phase);
	}
	/** Lets go of the decoder and of what it made. */
	function close() {
		if (decoder && decoder.state !== "closed") decoder.close();
		decoder = undefined;
		// Drawn after this, it would pass for a sign that new ones come.
		cancelAnimationFrame(drawing);
		drawing = 0;
		newest?.close();
		newest = undefined;
	}
	/** Says that nothing comes, unless a picture does soon. */
	function wait() {
		late ??= setTimeout(() => say("waiting"), patience);
	}

	function draw() {
		drawing = 0;
		const frame = newest;
		newest = undefined;
		if (!frame || !context) return;
		const { displayWidth: width, displayHeight: height } = frame;
		const resized = sized?.width !== width || sized.height !== height;
		if (resized) {
			sized = { width, height };
			// This empties the canvas too.
			Object.assign(canvas, sized);
		}
		context.drawImage(frame, 0, 0, width, height);
		frame.close();
		if (++drawn >= recovered) failures = 0;
		clearTimeout(late);
		late = undefined;
		say("live", resized ? sized : undefined);
	}
	function open() {
		const opened = new VideoDecoder({
			output(frame) {
				if (opened !== decoder) {
					frame.close();
					return;
				}
				// Decoders have few of them, and stop while the page keeps too many.
				newest?.close();
				newest = frame;
				drawing ||= requestAnimationFrame(draw);
			},
			error(error) {
				if (opened === decoder) failed(error);
			},
		});
		return opened;
	}

	/** Goes on from the next keyframe, and asks for one. */
	function lose() {
		pace.lose();
		close();
		wait();
		// Not at once, as the feed may be in the middle of handing out pieces.
		queueMicrotask(() => {
			if (!over) feed.restart();
		});
	}
	function failed(error: unknown) {
		const name = error instanceof DOMException ? error.name : "";
		if (name === "NotSupportedError") return giveUp("unsupported");
		// The browser takes a decoder back that has had nothing to do for a while.
		if (name !== "QuotaExceededError") {
			console.error("A device's video could not be decoded:", error);
			drawn = 0;
			if (++failures >= mostFailures) return giveUp("broken");
		}
		lose();
	}
	function take({ kind, data }: Piece) {
		if (over) return;
		if (kind === "description") {
			config = {
				codec: codecOf(data),
				description: data,
				optimizeForLatency: true,
			};
			pace.lose();
			return;
		}
		if (!config) return;
		const step = pace.next(kind === "keyframe", decoder?.decodeQueueSize ?? 0);
		if (step === "skip") return;
		if (step === "lose") return lose();
		try {
			decoder ??= open();
			if (step === "start") {
				decoder.reset();
				decoder.configure(config);
			}
			const type = kind === "keyframe" ? "key" : "delta";
			time += frameTime;
			decoder.decode(new EncodedVideoChunk({ type, timestamp: time, data }));
		} catch (error) {
			failed(error);
		}
	}

	// The browser can lose what was drawn, and an idle device would not send it again.
	canvas.addEventListener("contextrestored", lose, stopListening);
	say("starting");
	wait();
	unfollow = feed.follow(take);
	if (over) unfollow();
	return stop;
}
