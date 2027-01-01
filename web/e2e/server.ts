import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";

/*
 * Serves the built client as tern-server does: the same content security policy, and the
 * entry page at the client's addresses. What the client asks of the server itself, the tests
 * answer in the browser (`fake.ts`).
 */

const web = join(import.meta.dirname, "..");
const source = readFileSync(
	join(web, "../crates/server/src/own/web_client.rs"),
	"utf8",
);
const policy = /const CSP: &str = "([^"]*)";/
	.exec(source)?.[1]
	.replaceAll(/\\\n\s*/g, "");
if (!policy) throw new Error("web_client.rs has no CSP to test with");

const types: Record<string, string> = {
	".css": "text/css; charset=utf-8",
	".html": "text/html; charset=utf-8",
	".js": "text/javascript; charset=utf-8",
	".png": "image/png",
	".svg": "image/svg+xml",
	".webmanifest": "application/manifest+json",
};

/** The file of a path. As in `is_navigation`, an address is letters, digits, `-` and `_`. */
function fileOf(path: string) {
	const gallery = /^\/gallery(\/.*)$/.exec(path)?.[1];
	if (gallery)
		return join(web, "dist-gallery", gallery === "/" ? "index.html" : gallery);
	if (path === "/" || /^\/(?!api\/|assets\/)(?:[\w-]+\/)*[\w-]+\/?$/.test(path))
		return join(web, "dist/index.html");
	return join(web, "dist", path);
}

createServer((request, response) => {
	const { pathname } = new URL(request.url ?? "/", "http://localhost");
	const file = normalize(fileOf(pathname));
	response.setHeader("Content-Security-Policy", policy);
	try {
		const body = file.startsWith(web) && readFileSync(file);
		if (!body) throw new Error("outside the build");
		response.setHeader("Content-Type", types[extname(file)] ?? "text/plain");
		response.end(body);
	} catch {
		response.writeHead(404).end();
	}
}).listen(Number(process.env.PORT), "127.0.0.1");
