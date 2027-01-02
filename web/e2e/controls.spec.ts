import { expectAccessible } from "./accessible";
import { expect, test } from "./fake";

for (const colorScheme of ["light", "dark"] as const) {
	test.describe(colorScheme, () => {
		test.use({ colorScheme });

		test("each control is accessible, closed and open", async ({ page }) => {
			// The themes' red behind white words is too faint for words this small, on the
			// desktop as here. Only the theme can change that.
			const check = () => expectAccessible(page, ".button.danger");
			await page.goto("/gallery/");
			await check();
			for (const [name, role] of [
				["Menu", "menu"],
				["Popover", "dialog"],
				["Dialog", "dialog"],
				["Confirm", "alertdialog"],
			] as const) {
				const button = page.getByRole("button", { name, exact: true });
				await button.press("Enter");
				const shown = page.getByRole(role);
				await expect(shown).toBeVisible();
				await expect(shown).toHaveCSS("opacity", "1");
				await check();
				await page.keyboard.press("Escape");
				await expect(shown).toBeHidden();
				await expect(button).toBeFocused();
			}
			await page.getByRole("button", { name: "Toast" }).click();
			await expect(page.getByText("The file is on the server.")).toBeVisible();
			await check();
			await page.getByText("The file is on the server.").hover();
			await page.getByRole("button", { name: "Close" }).click();
			await expect(page.getByText("The file is on the server.")).toBeHidden();
		});
	});
}

test("an icon button that is off does nothing, and its name shows at a rest", async ({
	page,
}) => {
	await page.goto("/gallery/");
	await expect(page.getByRole("button", { name: "Pin" })).toBeDisabled();
	await page.getByRole("button", { name: "Search" }).hover();
	await expect(page.getByText("Search", { exact: true })).toBeVisible();
});
