import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button } from "../../src/controls/button";
import { useRoomOverKeyboard } from "../../src/layout";
import { locale } from "../../src/status";
import type { Screen, Session, Size } from "../../src/terminal/session";
import { Terminal } from "../../src/terminal/terminal";
import { terminalText } from "../../src/terminal/text";
import "./gallery.css";

/** A made-up shell, which the tests speak for (`window.shell`). */
class Shell implements Session {
	/** The emulator, while it follows. */
	screen: Screen | undefined;
	/** The sizes it heard, the first of which it was attached with. */
	sizes: Size[] = [];
	/** What the user typed, and what the emulator answered. */
	typed = "";
	replies = "";

	attach(screen: Screen, size: Size) {
		this.screen = screen;
		this.sizes.push(size);
		return () => {
			this.screen = undefined;
		};
	}
	input(data: string, reply: boolean) {
		if (reply) this.replies += data;
		else this.typed += data;
	}
	fit(size: Size) {
		this.sizes.push(size);
	}
}

declare global {
	interface Window {
		shell: Shell;
	}
}

window.shell = new Shell();

const language = locale(navigator.language);
document.documentElement.lang = language;

/** A terminal in the whole window, as a phone has it, once it is asked for. */
function Page() {
	const [open, setOpen] = useState(false);
	useRoomOverKeyboard();
	return (
		<main className="fixed inset-x-0 top-(--frame-top,0px) flex h-(--frame-height,100%) flex-col">
			<h1 className="sr-only">Terminal</h1>
			<div className="flex shrink-0 border-b border-border p-2">
				<Button onClick={() => setOpen(!open)}>
					{open ? "Close" : "Open"}
				</Button>
			</div>
			<div className="min-h-0 flex-1">
				{open && (
					<Terminal
						session={window.shell}
						name={language === "ko" ? "터미널 1" : "Terminal 1"}
						text={terminalText[language]}
					/>
				)}
			</div>
		</main>
	);
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Page />);
