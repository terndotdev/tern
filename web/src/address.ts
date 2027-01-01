import { useSyncExternalStore } from "react";

/*
 * Every address of the client, both ways. It only says which screen an address is and which
 * address a screen has; where the user is stays the business of the state behind the screens.
 * `docs/web.md` ("Addresses") lists the ones to come.
 */

/** A screen with an address of its own. */
export type Place = { screen: "list" } | { screen: "thread"; thread: string };

const list: Place = { screen: "list" };

/**
 * A thread's id as one part of a path. tern-server and the service worker answer a path of
 * letters, digits, `-` and `_` alone with the client, and an id can hold more, such as the
 * colons of a thread an agent started. So each other byte is `_` and its two hex digits.
 */
function partOf(id: string) {
	return encodeURIComponent(id)
		.replace(
			/[_.!~*'()]/g,
			(character) => `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
		)
		.replaceAll("%", "_");
}

/** The id `part` stands for, or null when no id has that part. */
function idOf(part: string) {
	try {
		const id = decodeURIComponent(part.replaceAll("_", "%"));
		return partOf(id) === part ? id : null;
	} catch {
		return null;
	}
}

/** The screen at `path`. An address no screen has, such as a mistyped one, is the list's. */
export function placeAt(path: string): Place {
	const part = /^\/threads\/([\w-]+)\/?$/.exec(path)?.[1];
	const thread = part && idOf(part);
	return thread ? { screen: "thread", thread } : list;
}

export function addressOf(place: Place) {
	return place.screen === "thread" ? `/threads/${partOf(place.thread)}` : "/";
}

const listeners = new Set<() => void>();

function changed() {
	for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
	if (!listeners.size) window.addEventListener("popstate", changed);
	listeners.add(listener);
	return () => {
		listeners.delete(listener);
		if (!listeners.size) window.removeEventListener("popstate", changed);
	};
}

/** The screen of the page's address, as it changes. */
export function usePlace() {
	return placeAt(useSyncExternalStore(subscribe, () => location.pathname));
}

/** Shows `place` and remembers the screen before it for the browser's Back. */
export function go(place: Place) {
	const address = addressOf(place);
	if (address === location.pathname) return;
	const fromList = placeAt(location.pathname).screen === "list";
	history.pushState({ fromList }, "", address);
	changed();
}

/** Shows `place` in place of the screen before it, which Back then passes over. */
export function replace(place: Place) {
	history.replaceState(null, "", addressOf(place));
	changed();
}

/**
 * Goes up to the list. Where the list is the screen before, that is one step back, so that
 * Back does not open the thread again. A thread opened by its address has none behind it.
 */
export function up() {
	if (history.state?.fromList) history.back();
	else replace(list);
}
