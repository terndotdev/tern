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
		<section
			className="mx-2 mt-2 flex items-start gap-1 rounded-lg border border-border bg-popover py-2 pr-1 pl-3 text-xs leading-normal"
			aria-label={text.httpNotice}
		>
			<p className="flex-1 self-center">
				{heldBack ? text.slowHttp : text.installHttps}
			</p>
			<IconButton
				icon={X}
				size={14}
				label={text.close}
				onClick={() => dismiss("1")}
			/>
		</section>
	);
}
