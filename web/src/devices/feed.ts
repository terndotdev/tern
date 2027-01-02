/**
 * A piece of a device's video, as the shared code takes it out of the hub's stream (`AvccChunk` of
 * `tern-devices`).
 */
export type Piece = {
	/**
	 * A `description` is the avcC record that the frames after it are read by. It comes where they
	 * need another decoder (`DecodeGate`). A `keyframe` stands by itself, and a `delta` builds on
	 * the frame before it. Both have the length of each of their units in front of it.
	 */
	kind: "description" | "keyframe" | "delta";
	data: Uint8Array<ArrayBuffer>;
};

/** The video of one screen of a device. */
export type Feed = {
	/**
	 * Has `take` called with each piece as it comes, with a description and a keyframe first.
	 * Returns how to stop. Nothing calls `take` after that.
	 */
	follow(take: (piece: Piece) => void): () => void;
	/**
	 * The picture lost its place in the video. Gives a description and a keyframe again as soon as
	 * it can, as those of an idle device are minutes apart. The picture asks once, so this goes on
	 * asking the device until they are there.
	 */
	restart(): void;
};

/** The size of a frame, in pixels. */
export type Size = { width: number; height: number };

/** How far a frame is turned clockwise for the picture to read upright (`device::rotation`). */
export type Turn = 0 | 90 | -90 | 180;
