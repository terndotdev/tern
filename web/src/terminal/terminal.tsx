import { useEffect, useRef, useState } from "react";
import { Button } from "../controls/button";
import { Empty } from "../controls/empty";
import { Problem } from "../controls/problem";
import type { Emulator } from "./emulator";
import { KeyBar } from "./key-bar";
import type { Session } from "./session";
import type { TerminalText } from "./text";

/** As many lines as the desktop keeps where its setting was not changed. */
const keptLines = 10_000;

/**
 * A terminal that shows `session`, in all the room it is given. Under it is the row of keys where
 * a finger points. Another `session` is another terminal, so keep the object of one between
 * renders.
 *
 * The emulator is a file of its own, which the browser gets when the first terminal shows.
 */
export function Terminal({
	session,
	name,
	text,
	scrollback = keptLines,
}: {
	session: Session;
	/** What the terminal is called, for a screen reader. */
	name: string;
	text: TerminalText;
	/** How many lines it keeps of what scrolled off. Counts from when it opens. */
	scrollback?: number;
}) {
	const host = useRef<HTMLElement>(null);
	const after = useRef<HTMLSpanElement>(null);
	const emulator = useRef<Emulator>(undefined);
	const [state, setState] = useState<"loading" | "open" | "failed">("loading");
	const [tries, setTries] = useState(0);
	const [control, setControl] = useState(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new name or language does not open it anew, and `tries` does
	useEffect(() => {
		let gone = false;
		setState("loading");
		setControl(false);
		import("./emulator")
			.then(({ openEmulator }) => {
				if (gone || !host.current) return;
				emulator.current = openEmulator(host.current, session, {
					scrollback,
					label: text.field(name),
					muchOutput: text.muchOutput,
					controlUsed: () => setControl(false),
					leave: () => after.current?.focus(),
				});
				setState("open");
			})
			.catch((error) => {
				if (gone) return;
				console.error("The terminal did not load:", error);
				setState("failed");
			});
		return () => {
			gone = true;
			emulator.current?.close();
			emulator.current = undefined;
		};
	}, [session, tries]);

	function holdControl(held: boolean) {
		emulator.current?.holdControl(held);
		setControl(held);
		// Its key comes from the keyboard, which a phone has up only for the terminal.
		if (held) emulator.current?.focus();
	}
	return (
		<div className="flex size-full min-h-0 min-w-0 flex-col bg-background">
			{/* The emulator measures its letters as it opens, so it is there from the start. */}
			<div className="relative min-h-0 flex-1 px-2 py-1">
				<section
					ref={host}
					aria-label={name}
					className="size-full touch-pinch-zoom overflow-hidden font-mono text-code **:[.composition-view]:bg-background! **:[.composition-view]:text-foreground! **:[.composition-view]:underline **:[.slider]:rounded-full! **:[.slider]:border-4! **:[.slider]:border-transparent! **:[.slider]:bg-clip-padding!"
				/>
				{state !== "open" && (
					<div className="absolute inset-0 flex flex-col bg-background">
						{state === "loading" ? (
							<Empty role="status">{text.loading}</Empty>
						) : (
							<div className="grid flex-1 place-content-center justify-items-center gap-3 p-6">
								<Problem role="alert">{text.failed}</Problem>
								<Button onClick={() => setTries(tries + 1)}>
									{text.retry}
								</Button>
							</div>
						)}
					</div>
				)}
			</div>
			{/* Where the focus goes from the terminal, whose Tab is the shell's. */}
			<span ref={after} tabIndex={-1} className="sr-only">
				{text.outside(name)}
			</span>
			<div className="hidden touch:block">
				<KeyBar
					text={text}
					control={control}
					holdControl={holdControl}
					press={(key) => emulator.current?.press(key)}
				/>
			</div>
		</div>
	);
}
