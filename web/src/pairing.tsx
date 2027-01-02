import { type FormEvent, useState } from "react";
import dark from "../../assets/icons/tern-dark.svg";
import light from "../../assets/icons/tern-light.svg";
import { Button } from "./controls/button";
import { Field } from "./controls/field";
import { Problem } from "./controls/problem";
import { needsHttps } from "./pwa";
import type { messages } from "./status";

/** The form that pairs this browser with the server, as the desktop's. */
export function Pairing({
	pairing,
	problem,
	connect,
	text,
}: {
	/** Whether a code is on its way. */
	pairing: boolean;
	/** Why there is no connection. */
	problem: string | null;
	connect: (code: string) => void;
	text: typeof messages.en;
}) {
	const [code, setCode] = useState("");

	function submit(event: FormEvent<HTMLFormElement>) {
		event.preventDefault();
		const value = code.trim();
		if (!value || pairing) return;
		setCode("");
		connect(value);
	}

	return (
		<main className="grid h-(--frame-height,100dvh) place-items-center overflow-auto px-6 pt-[max(24px,var(--spacing-safe-top))] pb-[max(24px,var(--spacing-safe-bottom))]">
			<form className="grid w-full max-w-[420px] gap-3" onSubmit={submit}>
				<picture>
					<source media="(prefers-color-scheme: dark)" srcSet={dark} />
					<img width={44} height={44} src={light} alt="" />
				</picture>
				<h1 className="text-lg leading-[1.75rem] font-normal">
					{text.connectTitle}
				</h1>
				<p id="code-help" className="leading-[1.6] text-muted-foreground">
					{text.connectHint}
				</p>
				<Field
					type="password"
					autoComplete="off"
					spellCheck={false}
					aria-label={text.code}
					aria-describedby="code-help"
					placeholder={text.code}
					value={code}
					onChange={(event) => setCode(event.target.value)}
					required
				/>
				<Problem role="status">{problem}</Problem>
				<div className="flex justify-end">
					<Button
						look="primary"
						type="submit"
						disabled={pairing || !code.trim()}
					>
						{pairing ? text.pairing : text.connect}
					</Button>
				</div>
				{needsHttps && (
					<p className="leading-[1.6] text-muted-foreground">
						{text.installHttps}
					</p>
				)}
			</form>
		</main>
	);
}
