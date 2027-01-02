import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button } from "../../src/controls/button";
import { Editor } from "../../src/editor/editor";
import type { FileText } from "../../src/editor/file-text";
import type { LanguageName } from "../../src/editor/languages";
import { editorText } from "../../src/editor/text";
import { useRoomOverKeyboard } from "../../src/layout";
import { locale } from "../../src/status";
import "./gallery.css";

const code = `//! How ripe the fruit of an orchard is.
use std::collections::HashMap;

/// A tree, by its name. 나무 이름은 한글도 돼요.
#[derive(Debug, Clone)]
pub struct Tree<'a> {
    name: &'a str,
    apples: u32,
}

const RIPE: u32 = 40;

impl Tree<'_> {
    /* Picks what is ripe, and no more than \`most\`. */
    pub fn pick(&mut self, most: u32) -> Option<u32> {
        let picked = self.apples.min(most);
        if picked == 0 || self.apples < RIPE {
            return None;
        }
        self.apples -= picked;
        println!("{} gave {picked} apples\\n", self.name);
        Some(picked)
    }
}

pub fn harvest(trees: &mut [Tree<'_>]) -> HashMap<String, u32> {
    let mut basket = HashMap::new();
    for tree in trees.iter_mut().filter(|tree| tree.apples > 0) {
        if let Some(apples) = tree.pick(25) {
            *basket.entry(tree.name.to_owned()).or_default() += apples;
        }
    }
    basket
}
`;

/** A made-up file, which the tests speak for (`window.file`). */
class Draft implements FileText {
	#show: ((text: string) => void) | undefined;
	/** Reads what the editor has, once the user changed it. */
	read: (() => string) | undefined;
	/** How often the user changed it. */
	edits = 0;

	constructor(readonly first: string) {}
	text() {
		return this.first;
	}
	follow(show: (text: string) => void) {
		this.#show = show;
		return () => {
			this.#show = undefined;
		};
	}
	edited(read: () => string) {
		this.read = read;
		this.edits++;
	}
	/** Has another than the user write the file. */
	write(text: string) {
		this.#show?.(text);
	}
	get followed() {
		return this.#show !== undefined;
	}
}

declare global {
	interface Window {
		file: Draft;
		/** Shows a file of this text in the place of the one before. */
		openFile(text: string, name?: LanguageName): void;
	}
}

const language = locale(navigator.language);
document.documentElement.lang = language;
window.file = new Draft(code);

/** An editor in the whole window, as a phone has it, once it is asked for. */
function Page() {
	const [open, setOpen] = useState(false);
	const [readOnly, setReadOnly] = useState(false);
	const [wrap, setWrap] = useState(false);
	const [shown, setShown] = useState<{
		file: Draft;
		language?: LanguageName;
	}>({ file: window.file, language: "rust" });
	useRoomOverKeyboard();
	window.openFile = (text, language) => {
		window.file = new Draft(text);
		setShown({ file: window.file, language });
		setOpen(true);
	};
	return (
		<main className="fixed inset-x-0 top-(--frame-top,0px) flex h-(--frame-height,100%) flex-col">
			<h1 className="sr-only">Editor</h1>
			<div className="flex shrink-0 gap-2 border-b border-border p-2">
				<Button onClick={() => setOpen(!open)}>
					{open ? "Close" : "Open"}
				</Button>
				<Button aria-pressed={readOnly} onClick={() => setReadOnly(!readOnly)}>
					Read only
				</Button>
				<Button aria-pressed={wrap} onClick={() => setWrap(!wrap)}>
					Wrap
				</Button>
			</div>
			<div className="min-h-0 flex-1">
				{open && (
					<Editor
						{...shown}
						name="orchard.rs"
						readOnly={readOnly}
						wrap={wrap}
						text={editorText[language]}
					/>
				)}
			</div>
		</main>
	);
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Page />);
