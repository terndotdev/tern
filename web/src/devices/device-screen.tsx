import { Late } from "../controls/late";
import type { device$DevicePlatform } from "../protocol/generated";
import type { Feed, Size, Turn } from "./feed";
import { type Corners, Frame, Notice } from "./frame";
import type { Input } from "./input";
import type { DeviceText } from "./text";

export type Props = {
	/**
	 * The video. Another object is another screen, such as the inner one of a device that folds, so
	 * keep the one of a screen between renders.
	 */
	feed: Feed;
	platform: device$DevicePlatform;
	/** What the device is called, for a screen reader. */
	name: string;
	/** How far the frames are turned for the picture to read upright. */
	degrees?: Turn;
	/** The size of the frames, where it is known before the first one. */
	size?: Size;
	corners?: Corners;
	/** What takes the user's input, while the device does. Keep the same object between renders. */
	input?: Input;
	/** Whether the connection to the device is gone for now. */
	lost?: boolean;
	text: DeviceText;
};

const load = () => import("./screen");

/** Why this page cannot decode video, as `text` has it. */
function obstacle() {
	// The browser has no `VideoDecoder` on such a page either, and then it is not to blame.
	if (!window.isSecureContext) return "insecure";
	return "VideoDecoder" in window ? undefined : "missing";
}

/**
 * The screen of a simulator or an emulator, as large as fits the room it is given. A pointer on it
 * is a finger on the device, and the keys go to the device while it has the focus.
 *
 * What draws it is a file of its own, which the browser gets when the first screen shows.
 */
export function DeviceScreen(props: Props) {
	const { text, degrees = 0, size, corners } = props;
	const why = obstacle();
	if (why)
		return (
			<Frame degrees={degrees} size={size} corners={corners} ground="muted">
				<Notice>{text[why]}</Notice>
			</Frame>
		);
	return (
		<Late load={load} text={text}>
			{({ Screen }) => <Screen {...props} />}
		</Late>
	);
}
