import { code, expect, session, test } from "./fake";

test("a code pairs and shows the threads", async ({ page, server: _ }) => {
	await page.goto("/");
	await page.getByLabel("Pairing code").fill("WRONG");
	await page.getByRole("button", { name: "Connect" }).click();
	await expect(page.getByText("This pairing code is invalid")).toBeVisible();
	await page.getByLabel("Pairing code").fill(code);
	await page.getByRole("button", { name: "Connect" }).click();
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
});

test("a pairing link pairs and leaves its code nowhere", async ({
	page,
	server: _,
}) => {
	await page.goto(`/pair?token=${code}`);
	await expect(
		page.getByRole("button", { name: "Second thread" }),
	).toBeVisible();
	expect(page.url()).not.toContain(code);
	await page.goto("about:blank");
	await page.goBack();
	expect(page.url()).not.toContain(code);
});

test("an approval is answered, and then a reply goes out", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	// A request comes first, so a reply has to wait for it.
	await expect(
		page.getByText("Respond to the pending request first."),
	).toBeVisible();
	await page.getByRole("button", { name: "Approve", exact: true }).click();
	await expect(page.getByRole("heading", { name: "Done" })).toBeInViewport();
	expect(server.commands).toMatchObject([
		{
			type: "runtime-request.respond",
			threadId: server.thread,
			decision: "accept",
		},
	]);

	const reply = page.getByRole("textbox", { name: "Reply" });
	await reply.fill("Now subtract.");
	await page.getByRole("button", { name: "Send", exact: true }).click();
	await expect(
		page.getByRole("article", { name: "You" }).getByText("Now subtract."),
	).toBeInViewport();
	await expect(reply).toHaveValue("");
	expect(server.commands[1]).toMatchObject({
		type: "message.dispatch",
		threadId: server.thread,
		text: "Now subtract.",
	});
});

test("a lost connection says so, keeps what was typed and comes back", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	await page.getByRole("button", { name: "Approve", exact: true }).click();
	const reply = page.getByRole("textbox", { name: "Reply" });
	await reply.fill("Typed before");
	const send = page.getByRole("button", { name: "Send", exact: true });
	await expect(send).toBeEnabled();
	await server.goAway();
	await expect(
		page.getByText("Server unreachable. Reconnecting…"),
	).toBeVisible();
	await expect(send).toBeDisabled();
	server.comeBack();
	await expect(send).toBeEnabled();
	await expect(reply).toHaveValue("Typed before");
});

test("what the agent does leaves a reader where they are", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 520 });
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	const answer = page.getByText("The project has a single math module.");
	await expect(answer).toBeInViewport();
	await answer.hover();
	await page.mouse.wheel(0, -2000);
	const question = page.getByRole("article", { name: "You" });
	await expect(question).toBeInViewport();
	server.finish();
	const latest = page.getByRole("button", { name: "Jump to latest" });
	await expect(latest).toBeVisible();
	await expect(page.getByText("Approve", { exact: true })).toBeHidden();
	await expect(question).toBeInViewport();
	await latest.click();
	await expect(page.getByText("and the tests pass.")).toBeVisible();
	await expect(latest).toBeHidden();
});

test("a finger or a wheel that moves nothing at the end leaves it following", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 520 });
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	const list = page.locator(".conversation-scroll");
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	const untilEnd = () =>
		list.evaluate(
			({ scrollHeight, scrollTop, clientHeight }) =>
				scrollHeight - scrollTop - clientHeight,
		);
	await expect.poll(untilEnd).toBeLessThan(2);
	// Playwright has no finger that moves in WebKit, so these are its events alone.
	await list.evaluate((list) => {
		const message = list.querySelector("article");
		if (!message) throw new Error("no message");
		for (const [type, touches] of [
			["touchstart", [{ clientY: 300 }]],
			["touchmove", [{ clientY: 200 }]],
			["touchmove", [{ clientY: 203 }]],
			["touchend", []],
		] as const) {
			const event = new Event(type, { bubbles: true });
			Object.defineProperty(event, "touches", { value: touches });
			message.dispatchEvent(event);
		}
		// As a long code block, which scrolls in itself.
		message.style.maxHeight = "30px";
		message.style.overflow = "auto";
		message.scrollTop = 20;
		message.dispatchEvent(
			new WheelEvent("wheel", { deltaY: -10, bubbles: true }),
		);
	});
	server.finish();
	await expect(page.getByText("and the tests pass.")).toBeVisible();
	await expect.poll(untilEnd).toBeLessThan(2);
});

test("who scrolled up a little stays there as the answer goes on", async ({
	page,
	server,
}) => {
	await page.setViewportSize({ width: 1440, height: 520 });
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Replay showcase" }).click();
	await expect(
		page.getByText("The project has a single math module."),
	).toBeVisible();
	server.finish();
	const answer = page.getByRole("article").last();
	await expect(answer).toContainText("and the tests pass.");
	const list = page.locator(".conversation-scroll");
	await list.evaluate(async (list) => {
		const rest = () => new Promise((done) => setTimeout(done, 700));
		const touch = (type: string, clientY?: number) => {
			const event = new Event(type, { bubbles: true });
			const touches = clientY === undefined ? [] : [{ clientY }];
			Object.defineProperty(event, "touches", { value: touches });
			list.dispatchEvent(event);
		};
		const goAbove = (rest: number) => {
			list.scrollTop = list.scrollHeight - list.clientHeight - rest;
		};
		await rest();
		touch("touchstart", 200);
		touch("touchmove", 290);
		goAbove(140);
		// A finger turns back a little as it leaves.
		touch("touchmove", 289);
		touch("touchend");
		await rest();
		// Virtuoso takes it down again in Safari, by as much as an answer grew meanwhile.
		goAbove(52);
		await rest();
	});
	await answer.evaluate((answer) => {
		answer.style.paddingBottom = "300px";
	});
	await page.waitForTimeout(700);
	expect(
		await list.evaluate(
			({ scrollHeight, scrollTop, clientHeight }) =>
				scrollHeight - scrollTop - clientHeight,
		),
	).toBeGreaterThan(300);
});

test.describe("on a phone", () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });

	test("Back goes from a thread to the list", async ({ page, server }) => {
		await server.pairedBefore();
		await page.goto("/");
		const row = page.getByRole("button", { name: "Replay showcase" });
		await row.click();
		await expect(
			page.getByText("The project has a single math module."),
		).toBeVisible();
		await expect(row).toBeHidden();
		await page.getByRole("button", { name: "All threads" }).click();
		await expect(row).toBeVisible();
	});
});

test("signing out ends the session and forgets it", async ({
	page,
	server,
}) => {
	await server.pairedBefore();
	await page.goto("/");
	await page.getByRole("button", { name: "Sign out" }).click();
	await expect(page.getByLabel("Pairing code")).toBeVisible();
	await expect.poll(() => server.ended).toEqual(["Bearer paired"]);
	expect(
		await page.evaluate((key) => localStorage.getItem(key), session),
	).toBeNull();
});
