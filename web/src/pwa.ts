const cachePrefix = "tern-shell-";
const disabled = "tern.shell-cache.disabled";

export const needsHttps =
	!window.isSecureContext && location.protocol === "http:";

function withShellCache(operation: () => Promise<void>) {
	// One lock for all builds/tabs. Only pages write; workers never create a cache.
	if (!("caches" in window) || !navigator.locks) return;
	void navigator.locks.request("tern-shell-cache", operation).catch(() => {
		// Installation and online use do not depend on Cache Storage.
	});
}

async function clearCaches(except?: string) {
	for (const name of await caches.keys()) {
		if (name.startsWith(cachePrefix) && name !== except)
			await caches.delete(name);
	}
}

export function forgetShellCache() {
	try {
		localStorage.setItem(disabled, "1");
	} catch {
		// Storage may be disabled. Still attempt to remove any existing cache.
	}
	withShellCache(() => clearCaches());
}

export function allowShellCache() {
	try {
		localStorage.removeItem(disabled);
	} catch {
		return;
	}
	primeShellCache();
}

function primeShellCache() {
	const shell = document.querySelector<HTMLMetaElement>(
		'meta[name="tern-shell"]',
	);
	if (!shell?.content || !shell.dataset.assets) return;
	const paths = shell.dataset.assets.split(" ");
	const name = cachePrefix + shell.content;
	withShellCache(async () => {
		if (localStorage.getItem(disabled)) return;
		if (await caches.has(name)) return;

		const signal = AbortSignal.timeout(8_000);
		// An open tab from an older build must not take over the current cache.
		const entry = await fetch("/index.html", {
			cache: "no-store",
			credentials: "omit",
			redirect: "error",
			signal,
		});
		const html = await entry.text();
		if (
			!entry.ok ||
			!html.includes(`name="tern-shell" content="${shell.content}"`)
		)
			return;
		const responses = await Promise.all(
			paths.map(async (path) => {
				const response = await fetch(path, {
					credentials: "omit",
					redirect: "error",
					signal,
				});
				if (!response.ok) throw new Error("Shell asset unavailable");
				return response;
			}),
		);
		if (localStorage.getItem(disabled)) return;
		const cache = await caches.open(name);
		try {
			for (const [index, path] of paths.entries()) {
				await cache.put(path, responses[index]);
			}
		} catch (error) {
			await caches.delete(name);
			throw error;
		}
		await clearCaches(name);
	});
}

export function startPwa() {
	if (!import.meta.env.PROD || !("serviceWorker" in navigator)) return;
	void navigator.serviceWorker
		.register("/sw.js", { updateViaCache: "none" })
		.catch(() => {
			// The browser can still use tern if service workers are disabled.
		});
	primeShellCache();
}
