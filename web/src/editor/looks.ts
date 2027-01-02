import { syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import { tagHighlighter, tags } from "@lezer/highlight";
import { cx } from "../controls/classes";

/** The colors of code, by the desktop's names for them. What is not here has the text's own. */
export const syntaxColors = syntaxHighlighting(
	tagHighlighter([
		{ tag: tags.comment, class: cx("text-syntax-comment") },
		{ tag: tags.keyword, class: cx("text-syntax-keyword") },
		{ tag: tags.self, class: cx("text-syntax-variable-special") },
		{ tag: tags.bool, class: cx("text-syntax-boolean") },
		{
			tag: [tags.null, tags.atom, tags.constant(tags.variableName)],
			class: cx("text-syntax-constant"),
		},
		{
			tag: [tags.number, tags.unit, tags.color],
			class: cx("text-syntax-number"),
		},
		{ tag: tags.string, class: cx("text-syntax-string") },
		{ tag: tags.escape, class: cx("text-syntax-string-escape") },
		{ tag: tags.regexp, class: cx("text-syntax-string-regex") },
		{
			tag: [
				tags.function(tags.variableName),
				tags.function(tags.propertyName),
				tags.macroName,
			],
			class: cx("text-syntax-function"),
		},
		{
			tag: [tags.typeName, tags.className, tags.namespace],
			class: cx("text-syntax-type"),
		},
		{ tag: tags.propertyName, class: cx("text-syntax-property") },
		{
			// A lifetime of Rust is the latter.
			tag: [tags.labelName, tags.special(tags.variableName)],
			class: cx("text-syntax-label"),
		},
		{ tag: tags.tagName, class: cx("text-syntax-tag") },
		{
			tag: [tags.attributeName, tags.annotation],
			class: cx("text-syntax-attribute"),
		},
		{
			tag: [tags.meta, tags.processingInstruction],
			class: cx("text-syntax-preproc"),
		},
		{ tag: tags.operator, class: cx("text-syntax-operator") },
		{ tag: tags.punctuation, class: cx("text-syntax-punctuation") },
		{ tag: tags.heading, class: cx("font-bold text-syntax-title") },
		{ tag: tags.emphasis, class: cx("italic") },
		{ tag: tags.strong, class: cx("font-bold") },
		{ tag: tags.strikethrough, class: cx("line-through") },
		{ tag: tags.link, class: cx("text-syntax-link-text") },
		{ tag: tags.url, class: cx("text-syntax-link-uri") },
		{ tag: tags.monospace, class: cx("text-syntax-text-code-span") },
	]),
);

/**
 * How the editor is drawn, in the place of what CodeMirror has for it. The font and its size come
 * from around it. The caret and the selection are the browser's own, which a finger can use.
 */
export const looks = EditorView.theme({
	"&": {
		height: "100%",
		color: "var(--color-editor-foreground)",
		backgroundColor: "var(--color-editor)",
	},
	"&.cm-focused": { outline: "none" },
	// Text that cannot be edited has no caret to say where the focus is.
	"&:has(.cm-content[contenteditable=false]:focus-visible)::after": {
		content: "''",
		position: "absolute",
		inset: "0",
		border: "2px solid var(--color-ring)",
		pointerEvents: "none",
		// Over the line numbers.
		zIndex: "201",
	},
	".cm-scroller": { fontFamily: "inherit", lineHeight: "inherit" },
	".cm-content": { padding: "6px 0", caretColor: "var(--color-caret)" },
	".cm-line": { padding: "0 10px 0 2px" },
	".cm-line::selection, .cm-line ::selection": {
		backgroundColor: "var(--color-selection)",
	},
	".cm-gutters": {
		color: "var(--color-editor-line-number)",
		backgroundColor: "var(--color-editor)",
		border: "none",
	},
	".cm-lineNumbers .cm-gutterElement": {
		minWidth: "calc(3ch + 12px)",
		padding: "0 6px",
	},
	".cm-activeLine": { backgroundColor: "var(--color-editor-active-line)" },
	".cm-activeLineGutter": {
		color: "var(--color-editor-active-line-number)",
		backgroundColor: "var(--color-editor-active-line)",
	},
});
