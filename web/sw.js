// The production build substitutes the cache name and exact asset paths.
const cacheName = "";
const assets = [];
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
  body { margin: 0; background: light-dark(#fcfcfc, #000); color: light-dark(#18181b, #f5f5f5); }
  main { box-sizing: border-box; max-width: 390px; margin: 0 auto; padding: 12vh 24px 32px; }
  h1 { font-size: 1.75rem; line-height: 1.2; letter-spacing: -.035em; margin: 0; }
  p { color: light-dark(#5e5e68, #a1a1a1); margin: 12px 0 20px; }
  a { display: inline-block; border: 1px solid light-dark(#e4e4e7, #ffffff20); border-radius: 8px;
      padding: .45rem .9rem; background: light-dark(#fff, #0c0c0d); color: inherit; }
</style>
<main><h1>${title}</h1><p>${hint}</p><a href="/">${retry}</a></main>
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
