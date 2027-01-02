// The production build substitutes the cache name and the exact paths of the files that a page
// stores ahead: all of assets/ but those whose names begin with one of `leftOut`.
const cacheName = "";
const assets = [];
/**
 * What only some pages load, and would hold up the first opening of all: the page that runs the
 * desktop's rules, and their module (docs/web.md, "In a package"). Such a file comes from the
 * server when it is first needed, and the browser keeps it as it keeps others.
 */
// biome-ignore lint/correctness/noUnusedVariables: the build reads it (vite.config.ts).
const leftOut = ["state-", "tern_web"];
const worker = self;

worker.addEventListener("install", (event) => {
	event.waitUntil(worker.skipWaiting());
});
worker.addEventListener("activate", (event) => {
	event.waitUntil(worker.clients.claim());
});

function appNavigation(path) {
	return (
		path === "/" ||
		path === "/index.html" ||
		(/^\/(?:[\w-]+\/)*[\w-]+\/?$/.test(path) &&
			!/^\/(?:api|assets|oauth|ws|mcp)(?:\/|$)/.test(path))
	);
}

function offlinePage() {
	const korean = /^ko(-|$)/i.test(navigator.language);
	const title = korean ? "서버에 연결할 수 없어요" : "Server unreachable";
	const hint = korean
		? "서버가 실행 중인지 확인하고 다시 시도하세요."
		: "Check that the server is running, then try again.";
	const retry = korean ? "다시 시도" : "Try again";
	return new Response(
		`<!doctype html>
<html lang="${korean ? "ko" : "en"}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>tern</title>
<style>
  :root { color-scheme: light dark; font: 14px/1.5 system-ui, sans-serif; }
  body { margin: 0; background: light-dark(#fcfcfc, #000000); color: light-dark(#18181b, #f5f5f5); }
  main { box-sizing: border-box; max-width: 468px; margin: 0 auto; padding: 30vh 24px 32px; }
  h1 { font-size: 1.125rem; font-weight: 400; margin: 0; }
  p { color: light-dark(#71717b, #a1a1a1); margin: 12px 0 20px; }
  a { display: inline-block; border: 1px solid light-dark(#d4d4d8, #ffffff1c); border-radius: 8px;
      padding: .45rem .9rem; color: inherit; text-decoration: none; font-weight: 500; }
</style>
<main><h1>${title}</h1><p>${hint}</p><a href="">${retry}</a></main>
</html>`,
		{
			status: 503,
			headers: {
				"Content-Type": "text/html; charset=utf-8",
				"Cache-Control": "no-store",
				"Content-Security-Policy":
					"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'",
			},
		},
	);
}

async function loadEntry(request) {
	// Mobile data can leave a LAN request pending. Match browserFetch's deadline.
	const deadline = new AbortController();
	const timer = setTimeout(() => deadline.abort(), 6_000);
	try {
		const response = await fetch(request, {
			signal: AbortSignal.any([request.signal, deadline.signal]),
		});
		// The connection can stall after headers. Finish the small HTML body
		// before committing to the original response.
		if (response.headers.get("Content-Type")?.startsWith("text/html")) {
			await response.clone().arrayBuffer();
		}
		return response;
	} catch {
		return offlinePage();
	} finally {
		clearTimeout(timer);
	}
}

worker.addEventListener("fetch", (event) => {
	const request = event.request;
	const url = new URL(request.url);
	if (request.method !== "GET" || url.origin !== worker.location.origin) return;

	if (request.mode === "navigate" && appNavigation(url.pathname)) {
		// Always use the server's current entry. A new deployment never uses old HTML.
		event.respondWith(loadEntry(request));
	} else if (!url.search && assets.includes(url.pathname)) {
		event.respondWith(
			caches
				.match(request, { cacheName })
				.catch(() => undefined)
				.then((cached) => cached ?? fetch(request)),
		);
	}
});
