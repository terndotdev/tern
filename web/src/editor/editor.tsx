import { useEffect, useRef } from "react";
import { cx } from "../controls/classes";
import { Late } from "../controls/late";
import type { CodeEditor, Settings } from "./code-editor";
import type { FileText } from "./file-text";
import type { LanguageName } from "./languages";
import type { EditorText } from "./text";

type Props = {
	/** The text. Another object is another file, so keep the one of a file between renders. */
	file: FileText;
	/** What the file is called, for a screen reader. */
	name: string;
	/** What its code is written in, if that is known. */
	language?: LanguageName;
	readOnly?: boolean;
	/** Whether a long line goes on in the next row. */
	wrap?: boolean;
	text: EditorText;
};

const load = () => import("./code-editor");

/**
 * The code of a file, in all the room it is given, which the user can edit unless it is
 * `readOnly`.
 *
 * What draws it is a file of its own, which the browser gets when the first editor shows.
 */
export function Editor(props: Props) {
	return (
		<Late load={load} text={props.text}>
			{({ openEditor }) => <Code {...props} openEditor={openEditor} />}
		</Late>
	);
}

function Code({
	file,
	name,
	language,
	readOnly = false,
	wrap = false,
	text,
	openEditor,
}: Props & { openEditor: typeof import("./code-editor").openEditor }) {
	const host = useRef<HTMLDivElement>(null);
	const editor = useRef<CodeEditor>(undefined);
	const label = readOnly ? name : text.field(name);
	useEffect(() => {
		if (!host.current) return;
		const opened = openEditor(host.current, file);
		editor.current = opened;
		return () => opened.close();
	}, [file, openEditor]);
	// After the one above, so that another file has them too.
	// biome-ignore lint/correctness/useExhaustiveDependencies: as said
	useEffect(() => {
		editor.current?.set({ label, language, readOnly, wrap } satisfies Settings);
	}, [file, openEditor, label, language, readOnly, wrap]);
	return (
		<div
			ref={host}
			className={cx(
				"size-full min-h-0 min-w-0 font-mono text-code leading-[1.25rem]",
				// Safari zooms into text under 16 px once it is edited.
				!readOnly && "pointer-coarse:text-base pointer-coarse:leading-[1.5rem]",
			)}
		/>
	);
}
