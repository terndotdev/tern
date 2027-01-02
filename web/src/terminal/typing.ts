/*
 * xterm.js takes what is typed from a hidden field. It goes by the keys, which is right for a
 * keyboard with keys. A phone's keyboard says little of them and changes the text instead: iOS
 * writes a Korean syllable by taking the last one away and putting a longer one there, and
 * Android rewrites a word until it is done. xterm.js sends such a change as if all of it were
 * new, so a shell would get the pieces beside each other.
 *
 * What xterm.js would get wrong is taken from the field here: what it held before, what it holds
 * now, and the keys that make the one of the other.
 */

/** Stands in an empty field, since a phone's keyboard tells of no Backspace where nothing is. */
const filler = "\u200b";

/** `text` as a shell deletes it: a character with the marks on it, such as an accent, in one. */
function characters(text: string) {
	return (
		text
			.replace(filler, "")
			.match(/(?:\p{M}|\u200d)+|[^\p{M}](?:\p{M}|\u200d)*/gu) ?? []
	);
}

/** What to type after `before` for it to read `after`. */
export function retype(before: string, after: string) {
	const was: string[] = characters(before);
	const is: string[] = characters(after);
	let same = 0;
	while (same < was.length && was[same] === is[same]) same++;
	const gone = was.length - same;
	const typed = is.slice(same).join("").replaceAll("\n", "\r");
	// The filler goes alone where the user deletes what the shell has before this field's text.
	if (!gone && !typed && before.includes(filler) && !after.includes(filler))
		return "\x7f";
	return "\x7f".repeat(gone) + typed;
}

type Pressed = Pick<
	KeyboardEvent,
	"key" | "keyCode" | "ctrlKey" | "metaKey" | "altKey"
>;

/** Whether a key changes the field, by which alone it can be told what it typed. */
function typesInField({ key, keyCode, ctrlKey, metaKey, altKey }: Pressed) {
	if (keyCode === 229 || key === "Unidentified") return true;
	if ([...key].length !== 1 || ctrlKey || metaKey || altKey) return false;
	// iOS names a Korean letter as the key, before the field has the syllable it goes into.
	return keyCode === 0 || key > "\x7f";
}

/**
 * Takes from `field`, in which xterm.js has the user type, what it would get wrong, and hands the
 * keys it stands for to `type`. The events are caught on their way at `host`, which is around the
 * field. `touch` says whether the keyboard is one on the screen.
 *
 * Returns how to end the word in the field, for when the shell's cursor went elsewhere, how to say
 * that a key is up again which sends no such event, and how to stop.
 */
export function followField(
	host: HTMLElement,
	field: HTMLTextAreaElement,
	type: (keys: string) => void,
	touch: () => boolean,
) {
	const stop = new AbortController();
	/** What the field holds as far as it was typed. xterm.js puts a selection there too. */
	let known = "";
	/** What of it is from before the change that comes. */
	let before = "";
	/** Whether xterm.js has dealt with the key that the next change comes from. */
	let handled = false;
	/** An accent waits for its letter. */
	let dead = false;
	/** An input method is at work and xterm.js shows and sends what it makes. */
	let composing = false;
	let composed: ReturnType<typeof setTimeout> | undefined;
	/** The focus leaves the field and comes back, which nobody else needs to hear of. */
	let refocusing = false;

	const typedText = () => field.value.replace(filler, "");
	function forget() {
		field.value = touch() ? filler : "";
		known = field.value;
	}
	/** As `forget`, where the keyboard does not know that the word it was at is over. */
	function endWord() {
		const midWord = typedText() !== "";
		forget();
		if (!midWord || !touch() || document.activeElement !== field) return;
		// iOS would take the syllable away that it thinks is still there, and only lets go of it
		// with the focus. The keyboard stays, as the focus is back before it could leave.
		refocusing = true;
		field.blur();
		field.focus({ preventScroll: true });
		refocusing = false;
	}

	function on<K extends keyof HTMLElementEventMap>(
		name: K,
		hear: (event: HTMLElementEventMap[K]) => void,
	) {
		const capture = { capture: true, signal: stop.signal };
		host.addEventListener(
			name,
			(event) => event.target === field && hear(event),
			capture,
		);
	}

	on("keydown", (event) => {
		if (/^(Shift|Control|Alt|Meta|CapsLock)$/.test(event.key)) return;
		// Some browsers name the bare letter here, and some the one with its accent.
		const accented = dead && [...event.key].length === 1;
		dead = event.key === "Dead";
		if (composing) {
			if (accented) event.stopPropagation();
			return;
		}
		handled = !(dead || accented || typesInField(event));
		if (!handled) {
			if (field.value !== known) forget();
			event.stopPropagation();
		} else if (event.key === "Backspace" && touch() && typedText()) {
			// The keyboard takes a Korean syllable apart letter by letter, in the field.
			handled = false;
			event.stopPropagation();
		} else {
			forget();
		}
	});
	on("keypress", (event) => {
		if (!handled && !composing) event.stopPropagation();
	});
	function release() {
		if (!composing) handled = false;
	}
	on("keyup", release);
	on("beforeinput", () => {
		// The browser's menu can cut a selection that xterm.js put here for it to copy.
		before = field.value === known ? known : "";
	});
	on("input", (event) => {
		if (composing) return;
		event.stopPropagation();
		known = field.value;
		if (handled) return;
		const keys = retype(before, known);
		// What is left stays, as the keyboard may still go on with the word.
		if (keys.endsWith("\r") || field.value === "") forget();
		if (keys) type(keys);
	});
	for (const name of [
		"compositionstart",
		"compositionupdate",
		"compositionend",
	] as const) {
		on(name, (event) => {
			// On a phone each change is typed as it comes, since Android composes all words.
			if (touch()) {
				event.stopPropagation();
				return;
			}
			// The next syllable can begin right as one ends.
			clearTimeout(composed);
			composing = true;
			// xterm.js sends what was made once the field has it, in a timer as this one.
			if (name === "compositionend")
				composed = setTimeout(() => {
					composing = false;
					known = field.value;
				});
		});
	}
	on("focus", (event) => {
		if (refocusing) event.stopPropagation();
		else forget();
	});
	on("blur", (event) => {
		if (refocusing) event.stopPropagation();
	});
	return { endWord, release, stop: () => stop.abort() };
}
