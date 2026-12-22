# Web client

[Run the client locally](../CONTRIBUTING.md#web-client) with Vite. The shell
in `web/src/main.tsx` checks the public environment descriptor at
`/.well-known/tern/environment`. Vite proxies just that route to the local
server. A successful check means a server is reachable. It does not pair the
browser or grant access to threads.

The shell uses the browser's language and color scheme. Its icons come from
`assets/icons/` and its colors follow the desktop palettes in
`crates/ui/themes/tern.json`.

The [protocol generator](ci.md#typescript-protocol-types) owns
`web/src/protocol/generated.ts`. TypeScript checks it together with the client.
Biome skips it so formatting cannot change the generator's output.
Vite writes production files to `web/dist/`.
