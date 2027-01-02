type Box = { left: number; top: number; width: number; height: number };

const within = (part: number) => Math.min(1, Math.max(0, part));

/**
 * Where on a picture drawn in `box` the pointer is, each from 0 to 1. A drag that left the picture
 * is at its edge, as on the desktop. `undefined` while the picture has no room.
 */
export function placeOn(
	box: Box,
	{ clientX, clientY }: { clientX: number; clientY: number },
) {
	if (!(box.width > 0 && box.height > 0)) return undefined;
	return {
		x: within((clientX - box.left) / box.width),
		y: within((clientY - box.top) / box.height),
	};
}
