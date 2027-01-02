import type { ComponentProps } from "react";

/** Code or output, which scrolls where it is long. */
export function CodeBlock(props: Omit<ComponentProps<"pre">, "className">) {
	return (
		<pre
			{...props}
			className="max-h-[18rem] overflow-auto rounded-lg border border-border/70 bg-secondary px-[14.4px] py-[12.8px] text-code leading-snug [tab-size:4] dark:border-transparent dark:bg-input-border/32"
		/>
	);
}
