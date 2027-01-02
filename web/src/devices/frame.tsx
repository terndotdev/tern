import type { CSSProperties, ReactNode } from "react";
import { cx } from "../controls/classes";
import type { Size, Turn } from "./feed";

/** A simulator's usual shape, until the device says its own. */
const usual: Size = { width: 9, height: 19.5 };

/** The corners of a picture, clockwise from the top left, as parts of its width. */
export type Corners = readonly [number, number, number, number];

/**
 * Room in the shape of a device's picture, as large as fits what it is given. What is in it can
 * count in `cqw` and `cqh` of it.
 */
export function Frame({
	size = usual,
	degrees,
	corners,
	ground,
	children,
}: {
	size?: Size;
	degrees: Turn;
	corners?: Corners;
	/**
	 * What is behind: `off` is the black of a screen that shows nothing yet. A picture has nothing,
	 * which would show around its corners.
	 */
	ground?: "off" | "muted";
	children: ReactNode;
}) {
	const sideways = Math.abs(degrees) === 90;
	const aspect = sideways ? size.height / size.width : size.width / size.height;
	const radii = (of: number) =>
		corners?.map((corner) => `${corner * of * 100}%`).join(" ");
	return (
		<div className="@container-size grid size-full place-items-center">
			{/* Both sides say their length: with `aspect-ratio` for one of them, Safari 18 makes what is
			    in it a little higher than it is. */}
			<div
				className={cx(
					"@container-size relative h-[min(100cqh,100cqw/var(--aspect))] w-[min(100cqw,100cqh*var(--aspect))] overflow-hidden",
					ground === "off" && "bg-device-off",
					ground === "muted" && "bg-muted",
				)}
				style={
					{
						"--aspect": aspect,
						borderRadius: corners && `${radii(1)} / ${radii(aspect)}`,
					} as CSSProperties
				}
			>
				{children}
			</div>
		</div>
	);
}

/** Says in the place of the picture why there is none, with what the user can do about it. */
export function Notice({
	role,
	children,
	action,
}: {
	role?: "alert";
	children: ReactNode;
	action?: ReactNode;
}) {
	return (
		<div className="grid size-full place-content-center justify-items-center gap-3 overflow-auto p-4 text-center text-muted-foreground">
			<p role={role}>{children}</p>
			{action}
		</div>
	);
}
