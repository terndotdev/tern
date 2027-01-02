/** At a keyframe, the frames before it are not worth their time if more than these wait. */
const few = 4;
/** More than these are half a second of a busy screen, which the user would see too late. */
const most = 30;

/**
 * Decides which frames the browser's decoder gets, so that a picture that fell behind drops what
 * is late and does not play it.
 *
 * A frame between two keyframes builds on the one before it, so none of them can be left out
 * alone: after a loss all of them are, up to the next keyframe. Which frames a stream has for a
 * decoder at all is for the shared code to say (`DecodeGate`). It knows nothing of the browser's,
 * which decodes in its own time and can fail later.
 */
export class Pace {
	/** Whether the decoder has what the next frame builds on. */
	private placed = false;

	/** The decoder has nothing any more that a frame could build on. */
	lose() {
		this.placed = false;
	}

	/**
	 * What to do with the next frame while `waiting` ones are not decoded yet: `decode` it, `start`
	 * over with it alone, `skip` it, or skip it and `lose` all that wait.
	 */
	next(
		keyframe: boolean,
		waiting: number,
	): "decode" | "start" | "skip" | "lose" {
		if (keyframe) {
			const start = !this.placed || waiting > few;
			this.placed = true;
			return start ? "start" : "decode";
		}
		if (!this.placed) return "skip";
		if (waiting <= most) return "decode";
		this.placed = false;
		return "lose";
	}
}
