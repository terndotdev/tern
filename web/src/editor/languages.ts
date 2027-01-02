import { type Language, StreamLanguage } from "@codemirror/language";
import { styleTags, tags } from "@lezer/highlight";

/**
 * What reads each language, by the name the desktop has for it (`language` in
 * `crates/conversation-view/src/file_panel.rs`, which says it by a file's name). Each is a file of
 * its own, and comes with the first text in that language. Only the parsers are named here, as the
 * packages also hold completions, which would bring much more.
 */
const languages = {
	rust: () =>
		import("@codemirror/lang-rust").then(({ rustLanguage }) =>
			// It names them, and leaves them without a color.
			rustLanguage.configure({ props: [styleTags({ Escape: tags.escape })] }),
		),
	typescript: () =>
		import("@codemirror/lang-javascript").then(
			({ typescriptLanguage }) => typescriptLanguage,
		),
	tsx: () =>
		import("@codemirror/lang-javascript").then(
			({ tsxLanguage }) => tsxLanguage,
		),
	// Files that end in .jsx as well.
	javascript: () =>
		import("@codemirror/lang-javascript").then(
			({ jsxLanguage }) => jsxLanguage,
		),
	json: () =>
		import("@codemirror/lang-json").then(({ jsonLanguage }) => jsonLanguage),
	markdown: () =>
		import("@codemirror/lang-markdown").then(
			({ markdownLanguage }) => markdownLanguage,
		),
	toml: () =>
		import("@codemirror/legacy-modes/mode/toml").then(({ toml }) =>
			StreamLanguage.define(toml),
		),
	yaml: () =>
		import("@codemirror/lang-yaml").then(({ yamlLanguage }) => yamlLanguage),
	python: () =>
		import("@codemirror/lang-python").then(
			({ pythonLanguage }) => pythonLanguage,
		),
	go: () => import("@codemirror/lang-go").then(({ goLanguage }) => goLanguage),
	swift: () =>
		import("@codemirror/legacy-modes/mode/swift").then(({ swift }) =>
			StreamLanguage.define(swift),
		),
	html: () =>
		import("@codemirror/lang-html").then(({ htmlLanguage }) => htmlLanguage),
	css: () =>
		import("@codemirror/lang-css").then(({ cssLanguage }) => cssLanguage),
	bash: () =>
		import("@codemirror/legacy-modes/mode/shell").then(({ shell }) =>
			StreamLanguage.define(shell),
		),
	c: () =>
		import("@codemirror/lang-cpp").then(({ cppLanguage }) => cppLanguage),
	cpp: () =>
		import("@codemirror/lang-cpp").then(({ cppLanguage }) => cppLanguage),
} satisfies Record<string, () => Promise<Language>>;

export type LanguageName = keyof typeof languages;

export const loadLanguage = (name: LanguageName): Promise<Language> =>
	languages[name]();
