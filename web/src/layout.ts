import { useEffect, useState, useSyncExternalStore } from "react";

/**
 * `wide` has the sidebar beside the conversation, `between` opens it over the conversation,
 * and a `phone` shows one of the two at a time. Beside a sidebar of its least width, 64rem is
 * where the conversation still has the whole width of its column.
 */
export type Layout = "wide" | "between" | "phone";

const queries = { wide: "(min-width: 64rem)", phone: "(max-width: 39.99rem)" };

export function useLayout(): Layout {
	const wide = useMatch(queries.wide);
	const phone = useMatch(queries.phone);
	return wide ? "wide" : phone ? "phone" : "between";
}

function useMatch(query: string) {
	return useSyncExternalStore(
		(changed) => {
			const list = matchMedia(query);
			list.addEventListener("change", changed);
			return () => list.removeEventListener("change", changed);
		},
		() => matchMedia(query).matches,
	);
}

/** A choice kept in this browser, for how the window looks. Without storage it lasts as long as the page. */
export function useKept(key: string, first: string) {
	const [value, setValue] = useState(() => {
		try {
			return localStorage.getItem(key) ?? first;
		} catch {
			return first;
		}
	});
	function keep(next: string) {
		setValue(next);
		try {
			localStorage.setItem(key, next);
		} catch {
			// Nothing but how the window looks is lost.
		}
	}
	return [value, keep] as const;
}

/**
 * Keeps the app to the part of the window the keyboard of a phone leaves. The keyboard lies
 * over the page, and only `visualViewport` says so. Safari from iOS 27 would make the page
 * itself shorter where it is asked to (`interactive-widget`), but an installed app then gets
 * the wrong height once the phone was turned.
 *
 * Safari also moves the page up to show the field, and leaves it there, with the top bar out
 * of sight and a gap under the composer. Only the app's own parts scroll, so the page goes back.
 */
export function useRoomOverKeyboard() {
	useEffect(() => {
		const viewport = window.visualViewport;
		if (!viewport) return;
		const page = document.documentElement;
		function follow() {
			if (!viewport) return;
			// The user moves about in a page they zoomed, and its viewport is small without a keyboard.
			const zoomed = Math.abs(viewport.scale - 1) >= 0.01;
			if (!zoomed && (window.scrollY || viewport.offsetTop)) scrollTo(0, 0);
			const { offsetTop } = viewport;
			// Less than none is left beside Safari's tabs on a phone's side.
			const height = Math.max(0, viewport.height);
			// Not `innerHeight`, which Safari has as low as the viewport while the keyboard comes.
			if (!zoomed && page.clientHeight - height > 120) {
				page.style.setProperty("--frame-top", `${offsetTop}px`);
				page.style.setProperty("--frame-height", `${height}px`);
				page.dataset.keyboard = height < 200 ? "tight" : "";
			} else {
				page.style.removeProperty("--frame-top");
				page.style.removeProperty("--frame-height");
				delete page.dataset.keyboard;
			}
		}
		viewport.addEventListener("resize", follow);
		viewport.addEventListener("scroll", follow);
		window.addEventListener("scroll", follow);
		follow();
		return () => {
			viewport.removeEventListener("resize", follow);
			viewport.removeEventListener("scroll", follow);
			window.removeEventListener("scroll", follow);
		};
	}, []);
}
