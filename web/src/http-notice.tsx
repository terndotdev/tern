import { X } from "lucide-react";
import { IconButton } from "./controls/button";
import { useKept } from "./layout";
import { needsHttps } from "./pwa";
import type { messages } from "./status";

/**
 * An iPhone or iPad, whose browsers all are Safari's engine. It holds its compilers back on a
 * page opened over plain HTTP (`docs/web.md`), and an iPad calls itself a Mac.
 */
const heldBack =
	/iPhone|iPad/.test(navigator.userAgent) ||
	(/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);

/** Says what opening tern over plain HTTP costs, until the user puts it away for good. */
export function HttpNotice({ text }: { text: typeof messages.en }) {
	const [dismissed, dismiss] = useKept("tern.web.http-notice", "");
	if (!needsHttps || dismissed) return null;
	return (
		<section className="notice" aria-label={text.httpNotice}>
			<p>{heldBack ? text.slowHttp : text.installHttps}</p>
			<IconButton
				icon={X}
				size={14}
				label={text.close}
				onClick={() => dismiss("1")}
			/>
		</section>
	);
}
