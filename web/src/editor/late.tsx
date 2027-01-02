import { type ReactNode, useEffect, useState } from "react";
import { Button } from "../controls/button";
import { Empty } from "../controls/empty";
import { Problem } from "../controls/problem";
import type { EditorText } from "./text";

/**
 * Shows what `children` makes of a module that the browser gets only now. `load` is an `import()`,
 * and the same function at each render.
 */
export function Late<Module>({
	load,
	text,
	children,
}: {
	load: () => Promise<Module>;
	text: EditorText;
	children: (module: Module) => ReactNode;
}) {
	const [found, setFound] = useState<{ module: Module } | "failed">();
	const [tries, setTries] = useState(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `tries` has it load once more
	useEffect(() => {
		let gone = false;
		setFound(undefined);
		load().then(
			(module) => {
				if (!gone) setFound({ module });
			},
			(error) => {
				if (gone) return;
				console.error("A part of the page did not load:", error);
				setFound("failed");
			},
		);
		return () => {
			gone = true;
		};
	}, [load, tries]);

	if (found === undefined)
		return (
			<div className="flex size-full">
				<Empty role="status">{text.loading}</Empty>
			</div>
		);
	if (found === "failed")
		return (
			<div className="grid size-full place-content-center justify-items-center gap-3 p-6">
				<Problem role="alert">{text.failed}</Problem>
				<Button onClick={() => setTries(tries + 1)}>{text.retry}</Button>
			</div>
		);
	return children(found.module);
}
