import {
	defaultKeymap,
	history,
	historyKeymap,
	indentWithTab,
	selectAll,
} from "@codemirror/commands";
import { indentOnInput, indentUnit } from "@codemirror/language";
import { diff } from "@codemirror/merge";
import {
	Annotation,
	ChangeSet,
	Compartment,
	EditorState,
	type Extension,
	type Text,
	Transaction,
} from "@codemirror/state";
import {
	EditorView,
	highlightActiveLine,
	highlightActiveLineGutter,
	keymap,
	lineNumbers,
} from "@codemirror/view";
import type { FileText } from "./file-text";
import { type LanguageName, loadLanguage } from "./languages";
import { countLateKeys } from "./late-keys";
import { linesOf, writtenWith } from "./line-ends";
import { looks, syntaxColors } from "./looks";
import { styleWithinPolicy } from "./policy";

styleWithinPolicy();

/** What can change while a file is open. */
export type Settings = {
	/** What a screen reader calls it. */
	label: string;
	/** Without one the text has no colors. */
	language: LanguageName | undefined;
	readOnly: boolean;
	/** Whether a long line goes on in the next row. */
	wrap: boolean;
};

/** A file's text on the page. */
export type CodeEditor = {
	set(settings: Settings): void;
	close(): void;
};

/** Marks a change that the file had, and not the user. */
const fromFile = Annotation.define<boolean>();

/** What a line of `text` has before it for each step in, by the first line that has one. */
const stepOf = (text: string) =>
	/^(?:\t| {2,8})(?=\S)/m.exec(text)?.[0] ?? "  ";

/** What makes `to` of `from`, and leaves alone what both have. */
function changesBetween(from: Text, to: Text): ChangeSet {
	// Without a limit, two long texts with little in common would take minutes.
	const found = diff(from.toString(), to.toString(), { scanLimit: 500 });
	return ChangeSet.of(
		found.map(({ fromA, toA, fromB, toB }) => ({
			from: fromA,
			to: toA,
			insert: to.slice(fromB, toB),
		})),
		from.length,
	);
}

/** What `readOnly` turns on or off. */
function keysOf({ readOnly }: Settings): Extension {
	if (!readOnly)
		return [
			indentOnInput(),
			highlightActiveLine(),
			highlightActiveLineGutter(),
			keymap.of([...defaultKeymap, ...historyKeymap, indentWithTab]),
			// Tab leaves after Escape, as the label says. CodeMirror has that end after 2 seconds,
			// which is too short for some. It is set after CodeMirror's own, until another key.
			EditorView.domEventObservers({
				keydown(event, view) {
					if (event.key === "Escape" && !event.isComposing)
						queueMicrotask(() => view.setTabFocusMode(600_000));
				},
			}),
		];
	return [
		EditorState.readOnly.of(true),
		// No keyboard comes up on a phone, and the arrows scroll.
		EditorView.editable.of(false),
		// The browser would select the whole page, and of the file only what is in sight.
		keymap.of([{ key: "Mod-a", run: selectAll }]),
	];
}

/**
 * Shows the text of `file` in `host`, which takes its size from the page. Call `set` right after.
 *
 * Only `editor.tsx` loads this module, and only once a file shows, as it brings CodeMirror.
 */
export function openEditor(host: HTMLElement, file: FileText): CodeEditor {
	const first = linesOf(file.text());
	let { ends } = first;
	const ofSettings = new Compartment();
	const ofLanguage = new Compartment();
	/**
	 * What the file had while the user was composing a word right there, until that is done. `ends`
	 * are then those of the text with it.
	 */
	let waiting: ChangeSet | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	let shown: LanguageName | undefined;
	let closed = false;

	const read = () =>
		writtenWith(waiting ? waiting.apply(view.state.doc) : view.state.doc, ends);
	const view = new EditorView({
		parent: host,
		state: EditorState.create({
			doc: first.doc,
			extensions: [
				ofSettings.of([]),
				ofLanguage.of([]),
				history(),
				EditorState.tabSize.of(2),
				indentUnit.of(stepOf(file.text())),
				lineNumbers(),
				syntaxColors,
				looks,
				EditorView.updateListener.of(
					({ docChanged, changes, transactions }) => {
						// What the file had brings its own ends.
						if (
							!docChanged ||
							transactions.some((one) => one.annotation(fromFile))
						)
							return;
						ends = {
							...ends,
							others: ends.others.map(
								waiting ? changes.map(waiting, true) : changes,
							),
						};
						waiting = waiting?.map(changes);
						file.edited(read);
					},
				),
			],
		}),
	});

	const lateKeys = countLateKeys(host, view);

	function apply(changes: ChangeSet) {
		view.dispatch({
			changes,
			annotations: [
				fromFile.of(true),
				// Undo takes back what the user did, and nothing that another wrote.
				Transaction.addToHistory.of(false),
			],
		});
	}
	/** Shows what waited once the word is there. No event says so on every system. */
	function settle() {
		clearTimeout(timer);
		timer = setTimeout(() => {
			if (!waiting) return;
			if (view.composing) return settle();
			const changes = waiting;
			waiting = undefined;
			apply(changes);
		}, 100);
	}
	const unfollow = file.follow((text) => {
		const next = linesOf(text);
		const { doc, selection } = view.state;
		const changes = changesBetween(doc, next.doc);
		ends = next.ends;
		waiting = undefined;
		if (changes.empty) return;
		// A change of the line that is being written would end the word, and split a syllable.
		const { from, to } = doc.lineAt(selection.main.head);
		if (view.composing && changes.touchesRange(from, to)) {
			waiting = changes;
			settle();
		} else apply(changes);
	});

	// The keyboard of a phone takes its room from the editor, and would leave the caret under it.
	let height = host.clientHeight;
	const observer = new ResizeObserver(() => {
		const before = height;
		height = host.clientHeight;
		if (height >= before || !view.hasFocus || view.state.readOnly) return;
		const { head } = view.state.selection.main;
		const caret = view.coordsAtPos(head);
		const top = caret && caret.top - host.getBoundingClientRect().top;
		// Not where the user scrolled away from it.
		if (top !== null && top >= 0 && top < before)
			view.dispatch({ effects: EditorView.scrollIntoView(head) });
	});
	observer.observe(host);

	return {
		set(settings) {
			const { label, language, wrap } = settings;
			view.dispatch({
				effects: ofSettings.reconfigure([
					keysOf(settings),
					// Text that cannot be edited would be out of the keyboard's reach.
					EditorView.contentAttributes.of({
						"aria-label": label,
						tabindex: "0",
					}),
					wrap ? EditorView.lineWrapping : [],
				]),
			});
			if (language === shown) return;
			shown = language;
			view.dispatch({ effects: ofLanguage.reconfigure([]) });
			if (!language) return;
			loadLanguage(language).then(
				(parser) => {
					if (!closed && shown === language)
						view.dispatch({ effects: ofLanguage.reconfigure(parser) });
				},
				(error) => {
					// The text is there all the same, in one color.
					console.error(`The colors of ${language} did not load:`, error);
					if (shown === language) shown = undefined;
				},
			);
		},
		close() {
			closed = true;
			clearTimeout(timer);
			observer.disconnect();
			unfollow();
			lateKeys.abort();
			view.destroy();
		},
	};
}
