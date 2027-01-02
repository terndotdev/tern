import type { Terminal } from "@xterm/xterm";

/*
 * xterm.js writes its styles into the page in two ways that tern-server's content security policy
 * refuses: `<style>` elements, and the `style` attribute set as text. The policy lets a script set
 * the same through the CSSOM, so that is where they go from here. xterm.js 6 has no option for
 * it. This reaches into what its types call private, so the package has an exact version, and
 * `e2e/terminal.spec.ts` fails where a newer one has it otherwise.
 */

/** The parts of xterm.js that its types leave out. */
type Inside = {
	_core: {
		coreService: { onUserInput(hear: () => void): void };
		_renderService: {
			_renderer: {
				value: {
					_rowFactory: { _addStyle(cell: HTMLElement, style: string): void };
				};
			};
		};
	};
};

const inside = (terminal: Terminal) => (terminal as unknown as Inside)._core;

/** Opens `terminal` in `host` within the policy. Returns how to take its styles away again. */
export function openWithin(terminal: Terminal, host: HTMLElement) {
	const sheets: CSSStyleSheet[] = [];
	const create = document.createElement;
	/** An element like `<style>`, whose text goes into a sheet of the page. */
	function styles() {
		const sheet = new CSSStyleSheet();
		sheets.push(sheet);
		document.adoptedStyleSheets.push(sheet);
		const element = create.call(document, "span");
		element.hidden = true;
		Object.defineProperty(element, "textContent", {
			set: (css: string) => sheet.replaceSync(css),
		});
		return element;
	}
	function remove() {
		document.adoptedStyleSheets = document.adoptedStyleSheets.filter(
			(sheet) => !sheets.includes(sheet),
		);
	}
	// It makes all its `<style>` elements while it opens, and keeps them.
	document.createElement = (name: string, options?: ElementCreationOptions) =>
		name === "style" ? styles() : create.call(document, name, options);
	try {
		terminal.open(host);
		// For what has no class: a color out of 16 million, and a character wider than its cell.
		const rows = inside(terminal)._renderService._renderer.value._rowFactory;
		rows._addStyle = (cell, style) => {
			cell.style.cssText += style;
		};
	} catch (error) {
		terminal.dispose();
		remove();
		throw error;
	} finally {
		// The page's own is on the prototype.
		Reflect.deleteProperty(document, "createElement");
	}
	return remove;
}

/**
 * Hears what the terminal sends, and whether it is a `reply` to a program rather than what the
 * user did. That the focus came or went counts as one, as of all who watch a shell only one may
 * tell it so.
 */
export function onSend(
	terminal: Terminal,
	send: (data: string, reply: boolean) => void,
) {
	let user = false;
	// It says so right before the data.
	inside(terminal).coreService.onUserInput(() => {
		user = true;
	});
	terminal.onData((data) => {
		const reply = !user;
		user = false;
		send(data, reply);
	});
}
