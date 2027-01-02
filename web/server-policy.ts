import { readFileSync } from "node:fs";

const source = readFileSync(
	new URL("../crates/server/src/own/web_client.rs", import.meta.url),
	"utf8",
);

const found = /const CSP: &str = "([^"]*)";/.exec(source)?.[1];
if (!found) throw new Error("web_client.rs has no CSP");

/** The content security policy tern-server sends, for what stands in for it here. */
export const policy = found.replaceAll(/\\\n\s*/g, "");
