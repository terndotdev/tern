import type { Page } from "@playwright/test";
import { expectAccessible } from "./accessible";
import { expect, test } from "./fake";

/*
 * A device's screen by itself (`gallery/device.tsx`), under the policy of tern-server. Its video is
 * H.264 that the page writes itself (`gallery/h264.ts`). `test` fails where the page breaks the
 * policy, so each of these looks out for that too.
 */

declare global {
	interface Window {
		/** What one of the tests below has the page keep of each decoder. */
		made: { decoders: VideoDecoder[]; frames: VideoFrame[] };
	}
}

const phone = { viewport: { width: 390, height: 844 }, hasTouch: true };

const button = (page: Page, name: string) =>
	page.getByRole("button", { name, exact: true });
const canvas = (page: Page) => page.locator("canvas");
const simulator = (page: Page) =>
	page.getByRole("application", {
		name: "iPhone screen. Shift+F6 leaves it.",
	});
const emulator = (page: Page) =>
	page.getByRole("textbox", { name: "Pixel screen. Shift+F6 leaves it." });
/** What the device heard since this was last asked. */
const heard = (page: Page) =>
	page.evaluate(() => window.device.heard.splice(0));
const fill = (page: Page, color: string) =>
	page.evaluate((color) => window.device.fill(color), color);

/** Loads the page, and leaves a test out where its browser has nothing to decode the video with. */
async function load(page: Page, browserName: string) {
	await page.goto("/gallery/device.html");
	const decodes = await page.evaluate(
		async () =>
			"VideoDecoder" in window &&
			(await VideoDecoder.isConfigSupported({ codec: "avc1.42c033" }))
				.supported === true,
	);
	// Chrome has one on every system, so nothing here goes untested without anyone noticing.
	if (browserName === "chromium") expect(decodes).toBe(true);
	test.skip(!decodes, "This build of WebKit decodes no H.264");
}
async function open(page: Page, browserName: string) {
	await load(page, browserName);
	await button(page, "Open").click();
	await expect(canvas(page)).toBeVisible();
}

/**
 * The color at a part of the picture's width and height, as it lies on the page. Not from a
 * screenshot, for which Playwright adds a style to WebKit that the policy refuses.
 */
const colorAt = (page: Page, x: number, y: number) =>
	canvas(page).evaluate(
		(canvas: HTMLCanvasElement, [x, y]) => {
			const box = canvas.getBoundingClientRect();
			const [right, down] = [(x - 0.5) * box.width, (y - 0.5) * box.height];
			const { rotate } = getComputedStyle(canvas);
			const angle = (Number.parseFloat(rotate) || 0) * (Math.PI / 180);
			const [cos, sin] = [Math.cos(angle), Math.sin(angle)];
			const across = (right * cos + down * sin) / canvas.offsetWidth + 0.5;
			const along = (down * cos - right * sin) / canvas.offsetHeight + 0.5;
			const color = canvas
				.getContext("2d")
				?.getImageData(across * canvas.width, along * canvas.height, 1, 1).data;
			const known = {
				red: [192, 86, 59],
				blue: [61, 111, 180],
				lime: [0, 255, 0],
				brown: [58, 43, 34],
			};
			// Browsers read a video's colors a little differently.
			const near = Object.entries(known).find(([, of]) =>
				of.every((part, at) => Math.abs(part - (color?.[at] ?? -99)) < 24),
			);
			return near?.[0] ?? `rgb(${color?.slice(0, 3).join(" ")})`;
		},
		[x, y],
	);
const expectColor = (page: Page, x: number, y: number, color: string) =>
	expect.poll(() => colorAt(page, x, y)).toBe(color);

test("what draws a device comes only once one shows, and can be tried again", async ({
	page,
}) => {
	const files: string[] = [];
	page.on("request", (request) => files.push(request.url()));
	await page.route(/\/screen-.*\.js$/, (route) => route.abort());
	await page.goto("/gallery/device.html", { waitUntil: "networkidle" });
	const screens = () => files.filter((file) => /\/screen-.*\.js$/.test(file));
	expect(screens()).toHaveLength(0);
	test.skip(
		await page.evaluate(() => !("VideoDecoder" in window)),
		"This build of WebKit has no VideoDecoder",
	);
	await button(page, "Open").click();
	await expect(page.getByRole("alert")).toHaveText(
		"Couldn’t load this view. Try again, or reload this page.",
	);
	await page.unroute(/\/screen-.*\.js$/);
	await button(page, "Try again").click();
	await expect(simulator(page)).toBeVisible();
});

for (const colorScheme of ["light", "dark"] as const)
	test.describe(colorScheme, () => {
		test.use({ colorScheme });

		test("a picture is accessible in each of its states", async ({
			page,
			browserName,
		}) => {
			await load(page, browserName);
			for (const width of [1440, 820, 390]) {
				await page.setViewportSize({ width, height: 800 });
				await page.evaluate(() => {
					window.device.answers = false;
				});
				await button(page, "Open").click();
				await expect(page.getByRole("status")).toHaveText(
					"Waiting for the device’s screen…",
				);
				await expectAccessible(page);
				await page.evaluate(() => {
					window.device.answers = true;
					window.device.begin();
				});
				await expect(canvas(page)).toBeVisible();
				await expectAccessible(page);
				await button(page, "Emulator").click();
				await button(page, "Lost").click();
				await expect(page.getByRole("status")).toHaveText(
					"Reconnecting to the device. Input is paused.",
				);
				await expectAccessible(page);
				await button(page, "Simulator").click();
				await button(page, "Found").click();
				await page.evaluate(() => {
					window.device.broken = true;
					window.device.breaks();
				});
				await expect(page.getByRole("alert")).toBeVisible();
				await expectAccessible(page);
				await button(page, "Close").click();
				await page.evaluate(() => {
					window.device.broken = false;
				});
			}
		});
	});

test("the picture fits its room in its shape, whichever way it is turned", async ({
	page,
	browserName,
}) => {
	await open(page, browserName);
	const room = await page.locator("main > div").last().boundingBox();
	// A phone turned a quarter clockwise has its top at the right.
	for (const [turn, sideways, red, blue] of [
		[0, false, [0.25, 0.25], [0.25, 0.6]],
		[90, true, [0.75, 0.25], [0.4, 0.25]],
		[180, false, [0.75, 0.75], [0.75, 0.4]],
		[-90, true, [0.25, 0.75], [0.6, 0.75]],
	] as const) {
		await test.step(`turned ${turn}°`, async () => {
			const box = await canvas(page).boundingBox();
			if (!box || !room) throw new Error("nothing shows");
			const shape = sideways ? 844 / 390 : 390 / 844;
			expect(box.width / box.height).toBeCloseTo(shape, 1);
			const filled = Math.max(box.width / room.width, box.height / room.height);
			expect(filled).toBeCloseTo(1, 2);
			await expectColor(page, red[0], red[1], "red");
			await expectColor(page, blue[0], blue[1], "blue");
		});
		await button(page, "Turn").click();
	}
});

test("new pictures come as they are sent", async ({ page, browserName }) => {
	await open(page, browserName);
	await expectColor(page, 0.25, 0.25, "red");
	await fill(page, "#00ff00");
	await expectColor(page, 0.25, 0.25, "lime");
	// A screen that folds has another feed, of another shape.
	await button(page, "Fold").click();
	await expectColor(page, 0.95, 0.5, "brown");
	expect(await page.evaluate(() => window.device.following)).toBe(0);
	await button(page, "Fold").click();
	await expectColor(page, 0.95, 0.5, "lime");
});

test("nothing of a video is left once its picture is gone", async ({
	page,
	browserName,
}) => {
	await page.addInitScript(() => {
		if (!("VideoDecoder" in window)) return;
		const made: { decoders: VideoDecoder[]; frames: VideoFrame[] } = {
			decoders: [],
			frames: [],
		};
		window.made = made;
		window.VideoDecoder = class extends VideoDecoder {
			constructor(init: VideoDecoderInit) {
				super({
					...init,
					output(frame) {
						made.frames.push(frame);
						init.output(frame);
					},
				});
				made.decoders.push(this);
			}
		};
	});
	/** How many were made, and how many of those still hold something. */
	const left = () =>
		page.evaluate(() => {
			const { decoders, frames } = window.made;
			return {
				made: decoders.length > 0 && frames.length > 0,
				decoders: decoders.filter(({ state }) => state !== "closed").length,
				// A frame that was closed has no size.
				frames: frames.filter(({ codedWidth }) => codedWidth > 0).length,
			};
		});
	await open(page, browserName);
	expect(await left()).toMatchObject({ made: true, decoders: 1 });
	// More than are drawn, and some that are still to come as it closes.
	await page.evaluate(() => {
		for (let frame = 0; frame < 20; frame++) window.device.frame();
	});
	await expect.poll(left).toMatchObject({ frames: 0 });
	await page.evaluate(() => {
		for (let frame = 0; frame < 20; frame++) window.device.frame();
		window.device.breaks();
	});
	await expect.poll(() => page.evaluate(() => window.device.restarts)).toBe(1);
	await page.evaluate(() => {
		for (let frame = 0; frame < 20; frame++) window.device.frame();
	});
	await button(page, "Close").click();
	expect(await page.evaluate(() => window.device.following)).toBe(0);
	expect(await left()).toEqual({ made: true, decoders: 0, frames: 0 });
});

test.describe("input", () => {
	test("a drag goes on beside the picture, and ends where it is let go", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		const box = await canvas(page).boundingBox();
		if (!box) throw new Error("no picture");
		const at = (x: number, y: number) =>
			[box.x + x * box.width, box.y + y * box.height] as const;
		await page.mouse.move(...at(0.5, 0.5));
		await page.mouse.down();
		await page.mouse.move(...at(0.5, 0.25));
		await page.mouse.move(...at(1.5, 0.25));
		await page.mouse.up();
		await page.mouse.move(...at(0.5, 0.5));
		expect(await heard(page)).toEqual([
			"begin 0.50 0.50 0",
			"move 0.50 0.25 0",
			"move 1.00 0.25 0",
			"end 1.00 0.25 0",
		]);
		await expect(simulator(page)).toBeFocused();
		// The other button is for a menu.
		await page.mouse.click(...at(0.5, 0.5), { button: "right" });
		expect(await heard(page)).toEqual([]);
	});

	test("a finger that is on a picture that goes away is lifted", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		for (const change of ["Turn", "Lost", "Close"]) {
			const box = await canvas(page).boundingBox();
			if (!box) throw new Error("no picture");
			await page.mouse.move(box.x + box.width / 2, box.y + box.height / 4);
			await page.mouse.down();
			await button(page, change).dispatchEvent("click");
			await expect
				.poll(() => page.evaluate(() => window.device.heard.length))
				.toBe(2);
			await page.mouse.up();
			const said = await heard(page);
			expect(said[0]).toMatch(/^begin 0.50 0.25/);
			expect(said.slice(1)).toEqual([said[0].replace("begin", "cancel")]);
			if (change === "Lost") {
				await simulator(page).click();
				await page.keyboard.press("a");
				expect(await heard(page)).toEqual([]);
				await button(page, "Found").click();
			}
		}
	});

	test("keys go to a simulator as keys, and Shift+F6 leaves it", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		await button(page, "Lost").focus();
		await page.keyboard.press("Tab");
		await expect(simulator(page)).toBeFocused();
		for (const key of ["h", "Shift+H", "?", "Enter", "Tab", "Shift+Tab"])
			await page.keyboard.press(key);
		expect(await page.evaluate(() => window.device.letter)).toBe("Tab");
		expect(await heard(page)).toEqual([
			"h",
			"shift+h",
			"?",
			"enter",
			"tab",
			"shift+tab",
		]);
		await simulator(page).evaluate((screen) => {
			const clipboardData = new DataTransfer();
			clipboardData.setData("text/plain", "한글 🦀");
			const about = { clipboardData, bubbles: true, cancelable: true };
			screen.dispatchEvent(new ClipboardEvent("paste", about));
		});
		expect(await heard(page)).toEqual(["paste 한글 🦀"]);
		await page.keyboard.press("Shift+F6");
		await expect(page.getByText("Left iPhone screen.")).toBeFocused();
		await page.keyboard.press("Shift+Tab");
		await expect(simulator(page)).toBeFocused();
	});

	test("letters go to an emulator as text, and other keys as keys", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		await button(page, "Emulator").click();
		await canvas(page).click({ force: true });
		await expect(emulator(page)).toBeFocused();
		await heard(page);
		await page.keyboard.type("Hi 1");
		await page.keyboard.press("Backspace");
		await page.keyboard.press("Enter");
		await page.keyboard.type("é");
		expect(await heard(page)).toEqual([
			...["text H", "text i", "text  ", "text 1"],
			...["backspace", "enter", "text é"],
		]);
		// The finger went to another field of the device, in which that word is not.
		await canvas(page).click({ force: true });
		await expect(emulator(page)).toBeFocused();
		await expect(emulator(page)).toHaveValue("");
		await heard(page);
		await page.keyboard.press("ControlOrMeta+Backspace");
		await page.keyboard.type("b");
		expect(await heard(page)).toEqual(["text b"]);
		await page.keyboard.press("Shift+F6");
		await expect(page.getByText("Left Pixel screen.")).toBeFocused();
	});

	test("a syllable goes to an emulator once it is made", async ({
		page,
		browserName,
	}) => {
		test.skip(
			browserName !== "chromium",
			"Only Chromium can be told to compose",
		);
		await open(page, browserName);
		await button(page, "Emulator").click();
		await emulator(page).focus();
		const browser = await page.context().newCDPSession(page);
		const compose = (text: string) =>
			browser.send("Input.imeSetComposition", {
				text,
				selectionStart: 1,
				selectionEnd: 1,
			});
		for (const text of ["ㅎ", "하", "한"]) await compose(text);
		expect(await heard(page)).toEqual([]);
		await browser.send("Input.insertText", { text: "한" });
		await compose("ㄱ");
		await compose("그");
		await compose("글");
		await browser.send("Input.insertText", { text: "글" });
		expect(await heard(page)).toEqual(["text 한", "text 글"]);
		await page.keyboard.press("Backspace");
		expect(await heard(page)).toEqual(["backspace"]);
	});

	test("a syllable that iOS writes anew is written anew on an emulator", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		await button(page, "Emulator").click();
		await emulator(page).evaluate((field: HTMLTextAreaElement) => {
			for (const text of ["ㅎ", "", "하", "하ㄴ"]) {
				field.value = text;
				field.dispatchEvent(new InputEvent("input", { bubbles: true }));
			}
		});
		expect(await heard(page)).toEqual([
			...["text ㅎ", "backspace", "text 하", "text ㄴ"],
		]);
	});
});

test.describe("on a phone", () => {
	test.use(phone);

	test("a tap is a finger on the device, and brings up no keyboard", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		const box = await canvas(page).boundingBox();
		if (!box) throw new Error("no picture");
		await page.touchscreen.tap(
			box.x + box.width * 0.25,
			box.y + box.height * 0.75,
		);
		expect(await heard(page)).toEqual(["begin 0.25 0.75 0", "end 0.25 0.75 0"]);
		await button(page, "Emulator").click();
		await expect(emulator(page)).toHaveAttribute("inputmode", "none");
	});

	test("the first finger goes on while a second one comes and goes", async ({
		page,
		browserName,
	}) => {
		test.skip(browserName !== "chromium", "Only Chromium can have two fingers");
		await open(page, browserName);
		const box = await canvas(page).boundingBox();
		if (!box) throw new Error("no picture");
		const at = (id: number, x: number, y: number) => ({
			id,
			x: box.x + x * box.width,
			y: box.y + y * box.height,
		});
		const browser = await page.context().newCDPSession(page);
		const touch = (type: string, ...touchPoints: ReturnType<typeof at>[]) =>
			browser.send("Input.dispatchTouchEvent", {
				type: type as "touchStart",
				touchPoints,
			});
		await touch("touchStart", at(1, 0.5, 0.5));
		await touch("touchStart", at(1, 0.5, 0.5), at(2, 0.25, 0.25));
		await touch("touchMove", at(1, 0.5, 0.75), at(2, 0.1, 0.1));
		await touch("touchEnd", at(1, 0.5, 0.75));
		await touch("touchEnd");
		expect(await heard(page)).toEqual([
			"begin 0.50 0.50 0",
			"move 0.50 0.75 0",
			"end 0.50 0.75 0",
		]);
		await touch("touchStart", at(1, 0.5, 0.5));
		await touch("touchCancel");
		expect(await heard(page)).toEqual([
			"begin 0.50 0.50 0",
			"cancel 0.50 0.50 0",
		]);
	});
});

test.describe("when the video fails", () => {
	const counts = (page: Page) =>
		page.evaluate(() => {
			const { follows, following, restarts } = window.device;
			return { follows, following, restarts };
		});

	test("the picture goes on from the next keyframe, which it asks for once", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		await page.evaluate(() => {
			window.device.answers = false;
			// One that was decoded right before is no sign that new ones come.
			window.device.frame();
			window.device.breaks();
		});
		await expect.poll(() => counts(page)).toMatchObject({ restarts: 1 });
		// What builds on the lost frames is of no use.
		await fill(page, "#00ff00");
		await expect(page.getByRole("status")).toHaveText(
			"No new picture from the device. Input is paused.",
		);
		await expectColor(page, 0.25, 0.25, "red");
		await canvas(page).click({ force: true });
		expect(await heard(page)).toEqual([]);

		await page.evaluate(() => window.device.begin());
		await expectColor(page, 0.25, 0.25, "lime");
		await expect(page.getByRole("status")).toHaveText("");
		await canvas(page).click({ force: true });
		expect(await heard(page)).toHaveLength(2);
		expect(await counts(page)).toEqual({
			follows: 1,
			following: 1,
			restarts: 1,
		});
	});

	test("one that fails again and again says so, and can be tried again", async ({
		page,
		browserName,
	}) => {
		await load(page, browserName);
		await page.evaluate(() => {
			window.device.broken = true;
		});
		await button(page, "Open").click();
		await expect(page.getByRole("alert")).toHaveText(
			"Couldn’t show the device’s screen.",
		);
		expect(await counts(page)).toEqual({
			follows: 1,
			following: 0,
			restarts: 2,
		});
		await page.evaluate(() => {
			window.device.broken = false;
		});
		await button(page, "Try again").click();
		await expectColor(page, 0.25, 0.25, "red");
		await expect(page.getByRole("alert")).toBeHidden();
	});

	test("frames that come too late are dropped, and the newest shows", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		await page.evaluate(() => {
			// As after the page was held up: all at once.
			for (let frame = 0; frame < 60; frame++) window.device.frame();
			window.device.fill("#00ff00");
		});
		await expectColor(page, 0.25, 0.25, "lime");
		expect(await counts(page)).toMatchObject({ following: 1, restarts: 1 });
	});

	test("the browser can lose what was drawn", async ({ page, browserName }) => {
		await open(page, browserName);
		await canvas(page).dispatchEvent("contextrestored");
		await expect.poll(() => counts(page)).toMatchObject({ restarts: 1 });
		await expectColor(page, 0.25, 0.25, "red");
	});

	test("a page out of sight follows no video, and keeps the last picture", async ({
		page,
		browserName,
	}) => {
		await open(page, browserName);
		// No browser here can put a page behind another.
		const show = (state: string) =>
			page.evaluate((state) => {
				Object.defineProperty(document, "visibilityState", {
					configurable: true,
					value: state,
				});
				document.dispatchEvent(new Event("visibilitychange"));
			}, state);
		await show("hidden");
		await expect.poll(() => counts(page)).toMatchObject({ following: 0 });
		await expectColor(page, 0.25, 0.25, "red");
		await fill(page, "#00ff00");
		// Until there is a new picture, the user would touch what is gone.
		await page.evaluate(() => {
			window.device.answers = false;
		});
		await show("visible");
		await expect.poll(() => counts(page)).toMatchObject({ following: 1 });
		await canvas(page).click({ force: true });
		expect(await heard(page)).toEqual([]);
		await page.evaluate(() => window.device.begin());
		await expectColor(page, 0.25, 0.25, "lime");
		await canvas(page).click({ force: true });
		expect(await heard(page)).toHaveLength(2);
		expect(await counts(page)).toEqual({
			follows: 2,
			following: 1,
			restarts: 0,
		});
	});
});

test.describe("a browser that cannot show it says why", () => {
	async function expectAccessibleEverywhere(page: Page) {
		for (const colorScheme of ["light", "dark"] as const) {
			await page.emulateMedia({ colorScheme });
			for (const width of [1440, 820, 390]) {
				await page.setViewportSize({ width, height: 800 });
				await expectAccessible(page);
			}
		}
	}

	test("as it has no decoder for this video", async ({ page, browserName }) => {
		await load(page, browserName);
		await page.evaluate(() => {
			window.device.profile = 0xff;
		});
		await button(page, "Open").click();
		await expect(page.getByRole("alert")).toHaveText(
			"This browser can’t play the device’s video. Open tern in another one.",
		);
		expect(await page.evaluate(() => window.device.following)).toBe(0);
		await expectAccessibleEverywhere(page);
	});

	for (const [why, take, says] of [
		[
			"as it decodes no video at all",
			() => {
				Reflect.deleteProperty(window, "VideoDecoder");
			},
			"This browser can’t show a device’s screen. Update it, or open tern in another one.",
		],
		[
			"as the connection is not secure",
			() => {
				Reflect.deleteProperty(window, "VideoDecoder");
				Object.defineProperty(window, "isSecureContext", { value: false });
			},
			"The device’s screen shows only over a secure connection. Open tern at an HTTPS address.",
		],
	] as const)
		test(why, async ({ page }) => {
			await page.addInitScript(take);
			await page.goto("/gallery/device.html");
			await button(page, "Open").click();
			await expect(page.getByText(says)).toBeVisible();
			expect(await page.evaluate(() => window.device.follows)).toBe(0);
			await expectAccessibleEverywhere(page);
		});
});
