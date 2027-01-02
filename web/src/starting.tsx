import { Button } from "./controls/button";
import { Problem } from "./controls/problem";
import type { messages } from "./status";

/** What shows until the desktop's rules are loaded, or that they did not load. */
export function Starting({
	text,
	failed,
}: {
	text: typeof messages.en;
	failed?: boolean;
}) {
	return (
		<main className="grid h-dvh place-content-center justify-items-center gap-3 p-6 text-muted-foreground">
			{failed ? (
				<>
					<Problem role="alert">{text.startFailed}</Problem>
					<Button onClick={() => window.location.reload()}>
						{text.reload}
					</Button>
				</>
			) : (
				<p role="status">{text.starting}</p>
			)}
		</main>
	);
}
