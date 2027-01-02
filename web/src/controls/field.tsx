import { Search, X } from "lucide-react";
import { type ComponentProps, useRef } from "react";
import { IconButton } from "./button";

/**
 * One line to write in. Its edge alone shows the focus. Forced colors draw every edge alike, and
 * there the outline shows, which is transparent otherwise.
 */
export function Field(props: Omit<ComponentProps<"input">, "className">) {
	return (
		<input
			{...props}
			className="h-button w-full rounded-lg border border-input-border px-[0.625rem] focus-visible:border-ring focus-visible:outline-transparent"
		/>
	);
}

/**
 * The search over a list, as the desktop's `search_input`. It has no edge: where the caret is says
 * that it has the focus. `search` gets each query, and whether the user is still composing it.
 */
export function SearchField({
	label,
	clear,
	query,
	search,
}: {
	label: string;
	/** The name of the button that empties it. */
	clear: string;
	query: string;
	search: (query: string, composing: boolean) => void;
}) {
	const field = useRef<HTMLInputElement>(null);
	return (
		<div className="relative">
			<Search
				size={14}
				className="absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
			/>
			<input
				ref={field}
				type="search"
				className="block h-button w-full pr-icon-button pl-[34px] focus-visible:outline-transparent [&::-webkit-search-cancel-button]:hidden"
				placeholder={label}
				aria-label={label}
				value={query}
				onChange={(event) =>
					search(
						event.target.value,
						(event.nativeEvent as InputEvent).isComposing,
					)
				}
				onCompositionEnd={(event) => search(event.currentTarget.value, false)}
			/>
			{query && (
				<IconButton
					look="bare"
					className="absolute inset-y-0 right-2 my-auto touch:right-0"
					icon={X}
					size={12}
					label={clear}
					onClick={() => {
						search("", false);
						field.current?.focus();
					}}
				/>
			)}
		</div>
	);
}
