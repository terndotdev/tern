import type { ComponentProps } from "react";

/** One line to write in. */
export function Field(props: Omit<ComponentProps<"input">, "className">) {
	return (
		<input
			{...props}
			className="h-button w-full rounded-lg border border-input-border px-[0.625rem] focus-visible:border-ring focus-visible:outline-offset-0"
		/>
	);
}
