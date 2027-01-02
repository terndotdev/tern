import { Toolbar } from "@base-ui/react/toolbar";
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp } from "lucide-react";
import { type ReactNode, useEffect, useRef } from "react";
import { cx } from "../controls/classes";
import type { Key } from "./keys";
import type { TerminalText } from "./text";

/** A key held down goes on after this long, this often, in ms. */
const wait = 400;
const pace = 60;

const key = cx(
	"grid min-h-11 min-w-11 flex-1 touch-manipulation place-items-center rounded-lg text-sm select-none hover:bg-accent active:bg-button-active aria-pressed:bg-primary aria-pressed:text-primary-foreground",
);

/** An arrow, which goes on while it is held. */
function Arrow({
	label,
	press,
	children,
}: {
	label: string;
	press: () => void;
	children: ReactNode;
}) {
	const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
	const held = useRef(false);
	// A render in between brings a new `press`.
	const latest = useRef(press);
	useEffect(() => {
		latest.current = press;
	});
	const stop = () => clearTimeout(timer.current);
	useEffect(() => () => clearTimeout(timer.current), []);
	function repeat() {
		held.current = true;
		latest.current();
		timer.current = setTimeout(repeat, pace);
	}
	return (
		<Toolbar.Button
			className={key}
			aria-label={label}
			onPointerDown={(event) => {
				if (event.button !== 0) return;
				held.current = false;
				stop();
				timer.current = setTimeout(repeat, wait);
			}}
			onPointerUp={stop}
			onPointerLeave={stop}
			onPointerCancel={stop}
			onContextMenu={(event) => event.preventDefault()}
			onClick={(event) => {
				// The click that ends a hold is no press of its own. That of a keyboard counts none,
				// and may come after a hold that ended beside the button.
				if (!held.current || event.detail === 0) press();
				held.current = false;
			}}
		>
			{children}
		</Toolbar.Button>
	);
}

/**
 * The keys that a phone's keyboard has not, in a row to put above it. Ctrl stays on for the next
 * key, from here or from the keyboard. Pressing one leaves the focus where it is, so the keyboard
 * stays.
 */
export function KeyBar({
	text,
	control,
	holdControl,
	press,
}: {
	text: TerminalText;
	control: boolean;
	holdControl: (held: boolean) => void;
	press: (key: Key) => void;
}) {
	return (
		<Toolbar.Root
			aria-label={text.keys}
			className="flex shrink-0 overflow-x-auto border-t border-border bg-background p-1"
			onMouseDown={(event) => event.preventDefault()}
		>
			<Toolbar.Button className={key} onClick={() => press("Escape")}>
				Esc
			</Toolbar.Button>
			<Toolbar.Button className={key} onClick={() => press("Tab")}>
				Tab
			</Toolbar.Button>
			<Toolbar.Button
				className={key}
				aria-pressed={control}
				onClick={() => holdControl(!control)}
			>
				Ctrl
			</Toolbar.Button>
			<Arrow label={text.left} press={() => press("ArrowLeft")}>
				<ArrowLeft size={16} />
			</Arrow>
			<Arrow label={text.down} press={() => press("ArrowDown")}>
				<ArrowDown size={16} />
			</Arrow>
			<Arrow label={text.up} press={() => press("ArrowUp")}>
				<ArrowUp size={16} />
			</Arrow>
			<Arrow label={text.right} press={() => press("ArrowRight")}>
				<ArrowRight size={16} />
			</Arrow>
		</Toolbar.Root>
	);
}
