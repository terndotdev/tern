import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button } from "../../src/controls/button";
import { Diff } from "../../src/editor/diff";
import type { DiffLine } from "../../src/editor/diff-rows";
import { editorText } from "../../src/editor/text";
import { locale } from "../../src/status";
import "./gallery.css";

const patch = `@@ -12,15 +12,17 @@ impl Tree<'_> {
 impl Tree<'_> {
     /* Picks what is ripe. */
-    pub fn pick(&mut self, most: u32) -> u32 {
-        let picked = self.apples;
-        self.apples = 0;
-        picked
+    pub fn pick(&mut self, most: u32) -> Option<u32> {
+        let picked = self.apples.min(most);
+        if picked == 0 || self.apples < RIPE {
+            return None;
+        }
+        self.apples -= picked;
+        println!("{} gave {picked} apples, and the rest stays on the tree until it is ripe", self.name);
+        Some(picked)
     }
 }
@@ -41,5 +43,5 @@ pub fn harvest(trees: &mut [Tree<'_>]) -> HashMap<String, u32> {
 	let mut basket = HashMap::new();
-	// 익은 사과만 담아요
+	// 익은 사과만 바구니에 담아요
 	basket
-}
\\ No newline at end of file
+}
`;

/**
 * Lines of a patch for this page alone. The client gets them read and numbered from
 * `tern_git::diff`.
 */
function read(patch: string): DiffLine[] {
	let [before, after] = [0, 0];
	return patch
		.trimEnd()
		.split("\n")
		.map((line) => {
			const text = line.slice(1);
			const [, left, right] = /^@@ -(\d+)\S* \+(\d+)/.exec(line) ?? [];
			if (left && right) {
				[before, after] = [Number(left), Number(right)];
				return { kind: "hunk", text: line };
			}
			if (line[0] === "+") return { kind: "added", new: after++, text };
			if (line[0] === "-") return { kind: "removed", old: before++, text };
			if (line[0] === "\\") return { kind: "noNewline", text: line };
			return { kind: "context", old: before++, new: after++, text };
		});
}

/** A long one, of which only a part is on the page. */
const long = `@@ -1,20000 +1,20000 @@\n${Array.from(
	{ length: 10_000 },
	(_, line) => ` same ${line}\n-old ${line}\n+new ${line}\n`,
).join("")}`;

const language = locale(navigator.language);
document.documentElement.lang = language;
const files = { "orchard.rs": patch, "long.txt": long };

function Page() {
	const [file, setFile] = useState<{
		name: keyof typeof files;
		lines: DiffLine[];
	}>();
	/** Reads the file's lines anew, as after another change of it. */
	const show = (name: keyof typeof files) =>
		setFile({ name, lines: read(files[name]) });
	return (
		<main className="fixed inset-0 flex flex-col">
			<h1 className="sr-only">Diff</h1>
			<div className="flex shrink-0 gap-2 border-b border-border p-2">
				<Button
					onClick={() => (file ? setFile(undefined) : show("orchard.rs"))}
				>
					{file ? "Close" : "Open"}
				</Button>
				<Button onClick={() => show("long.txt")}>Long</Button>
			</div>
			<div className="min-h-0 flex-1">
				{file && <Diff {...file} text={editorText[language]} />}
			</div>
		</main>
	);
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Page />);
