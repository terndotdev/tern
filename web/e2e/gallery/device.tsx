import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button } from "../../src/controls/button";
import { DeviceScreen } from "../../src/devices/device-screen";
import type { Feed, Piece, Turn } from "../../src/devices/feed";
import type { Input, Modifiers, Touch } from "../../src/devices/input";
import { deviceText } from "../../src/devices/text";
import { locale } from "../../src/status";
import { Encoder } from "./h264";
import "./gallery.css";

const language = locale(navigator.language);
document.documentElement.lang = language;

/** A tile of the made-up home screen for each of these. */
const tiles = [
	"#c0563b",
	"#d99a2b",
	"#6a9a3c",
	"#2f8f83",
	"#3d6fb4",
	"#7c55b0",
];

/** The keys of an emulator, as `android/input.rs` has them. The rest it takes as text. */
const emulatorKeys = new Set([
	...["up", "down", "left", "right", "tab"],
	...["enter", "backspace", "escape", "delete"],
]);

/** A made-up device, which the tests speak for and ask what it heard (`window.device`). */
class Device implements Feed, Input {
	/** What the user did, each in a few words. */
	heard: string[] = [];
	/** Has the page show that. */
	show: ((last: string) => void) | undefined;
	/** Whether it is an emulator, which takes text. */
	typed = false;
	/** What the keyboard typed by the last key. */
	letter = "";
	/** How often a picture began to follow it, and how many do. */
	follows = 0;
	following = 0;
	/** How often a picture asked for a keyframe. */
	restarts = 0;
	/** Whether it goes on by itself after that. */
	answers = true;
	/** Whether each keyframe has a frame after it that is none. */
	broken = false;
	/** What it writes into the description as the kind of its H.264, for one nobody can decode. */
	profile: number | undefined;
	private readonly encoder: Encoder;
	private readonly screen: CanvasRenderingContext2D;
	private take: ((piece: Piece) => void) | undefined;

	constructor(
		readonly width: number,
		readonly height: number,
		private readonly ground: string,
	) {
		this.encoder = new Encoder(width, height);
		const canvas = Object.assign(document.createElement("canvas"), {
			width,
			height,
		});
		const screen = canvas.getContext("2d", { willReadFrequently: true });
		if (!screen) throw new Error("no canvas");
		this.screen = screen;
		this.draw();
	}

	follow(take: (piece: Piece) => void) {
		this.take = take;
		this.follows++;
		this.following++;
		if (this.answers) this.begin();
		return () => {
			this.take = undefined;
			this.following--;
		};
	}
	restart() {
		this.restarts++;
		if (this.answers) this.begin();
	}
	/** Sends what a picture begins with. */
	begin() {
		const data = this.encoder.description.slice();
		if (this.profile !== undefined) data[1] = this.profile;
		this.take?.({ kind: "description", data });
		this.frame(true);
		if (this.broken) this.breaks();
	}
	frame(keyframe = false) {
		const { width, height } = this;
		const picture = this.screen.getImageData(0, 0, width, height);
		const data = this.encoder.frame(picture, keyframe);
		this.take?.({ kind: keyframe ? "keyframe" : "delta", data });
	}
	/** Sends a frame that is none. */
	breaks() {
		this.take?.({ kind: "delta", data: Uint8Array.of(0, 0, 0, 9, 1, 2, 3) });
	}
	/** Fills the whole screen, which shows whether a frame came. */
	fill(color: string) {
		this.screen.fillStyle = color;
		this.screen.fillRect(0, 0, this.width, this.height);
		this.frame();
	}

	private hear(what: string) {
		this.heard.push(what);
		this.show?.(what);
	}
	touch({ phase, x, y, degrees }: Touch) {
		this.hear(`${phase} ${x.toFixed(2)} ${y.toFixed(2)} ${degrees}`);
	}
	key(name: string, { control, shift, alt }: Modifiers, typed: string) {
		this.letter = typed;
		if (this.typed && !emulatorKeys.has(name)) return false;
		const held = [control && "control", shift && "shift", alt && "alt"];
		this.hear([...held.filter(Boolean), name].join("+"));
		return true;
	}
	text(text: string) {
		this.hear(`text ${text}`);
	}
	paste(text: string) {
		this.hear(`paste ${text}`);
	}
	/** A home screen, which has its own top left corner. */
	private draw() {
		const { screen, width, height } = this;
		const unit = width / 24;
		screen.fillStyle = this.ground;
		screen.fillRect(0, 0, width, height);
		screen.fillStyle = "#ffffff";
		screen.font = `600 ${unit * 1.2}px sans-serif`;
		screen.fillText("9:41", unit * 2, unit * 2.4);
		screen.font = `700 ${unit * 2}px sans-serif`;
		screen.fillText("Orchard", unit * 2, unit * 7);
		tiles.forEach((color, at) => {
			const [x, y] = [at % 2, Math.floor(at / 2)];
			screen.fillStyle = color;
			screen.beginPath();
			screen.roundRect(
				unit * (2 + x * 10.5),
				unit * (9 + y * 9),
				...([unit * 9.5, unit * 8] as const),
				unit,
			);
			screen.fill();
		});
		screen.fillStyle = "#ffffff";
		screen.fillRect(unit * 8, height - unit, unit * 8, unit / 3);
	}
}

declare global {
	interface Window {
		device: Device;
		/** The other screen of the device, as of one that folds. */
		inner: Device;
	}
}

window.device = new Device(390, 844, "#22313a");
window.inner = new Device(600, 800, "#3a2b22");

const next = { 0: 90, 90: 180, 180: -90, [-90]: 0 } as const;
const words = {
	en: { simulator: "iPhone screen", emulator: "Pixel screen" },
	ko: { simulator: "iPhone 화면", emulator: "Pixel 화면" },
}[language];

function Page() {
	const [open, setOpen] = useState(false);
	const [degrees, turn] = useState<Turn>(0);
	const [inner, fold] = useState(false);
	const [emulator, setEmulator] = useState(false);
	const [lost, lose] = useState(false);
	const [last, show] = useState("");
	const device = inner ? window.inner : window.device;
	device.typed = emulator;
	device.show = show;
	// The same corners, as parts of the width that the turned picture has.
	const { width, height } = device;
	const round = (0.14 * width) / (degrees % 180 ? height : width);
	return (
		<main className="fixed inset-0 flex flex-col">
			<h1 className="sr-only">Device</h1>
			<div className="flex shrink-0 flex-wrap gap-2 border-b border-border p-2">
				<Button onClick={() => setOpen(!open)}>
					{open ? "Close" : "Open"}
				</Button>
				<Button onClick={() => turn(next[degrees])}>Turn</Button>
				<Button onClick={() => fold(!inner)}>Fold</Button>
				<Button onClick={() => setEmulator(!emulator)}>
					{emulator ? "Simulator" : "Emulator"}
				</Button>
				<Button onClick={() => lose(!lost)}>{lost ? "Found" : "Lost"}</Button>
				<p className="min-h-5 w-full text-muted-foreground">{last}</p>
			</div>
			<div className="min-h-0 flex-1">
				{open && (
					<DeviceScreen
						feed={device}
						input={device}
						platform={emulator ? "android" : "ios"}
						name={emulator ? words.emulator : words.simulator}
						degrees={degrees}
						corners={[round, round, round, round]}
						lost={lost}
						text={deviceText[language]}
					/>
				)}
			</div>
		</main>
	);
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Page />);
