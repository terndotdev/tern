import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig, type Plugin } from "vite";

function pwa(): Plugin {
	return {
		name: "tern-pwa",
		apply: "build",
		generateBundle: {
			order: "post",
			handler(_options, bundle) {
				const entry = bundle["index.html"];
				if (entry?.type !== "asset" || typeof entry.source !== "string") {
					this.error("Missing tern web entry");
				}
				const worker = readFileSync(
					new URL("./sw.js", import.meta.url),
					"utf8",
				);
				const leftOut = /^const leftOut = (\[.*\]);$/m.exec(worker)?.[1];
				if (!leftOut) this.error("sw.js does not say what it leaves out");
				const others: string[] = JSON.parse(leftOut);
				const assets = Object.keys(bundle)
					.filter(
						(name) =>
							name.startsWith("assets/") &&
							!others.some((start) => name.startsWith(`assets/${start}`)),
					)
					.sort()
					.map((name) => `/${name}`);
				const id = createHash("sha256")
					.update(entry.source)
					.update(JSON.stringify(assets))
					.update(worker)
					.digest("hex");
				entry.source = entry.source.replace(
					"</head>",
					`<meta name="tern-shell" content="${id}" data-assets="${assets.join(" ")}">\n</head>`,
				);
				this.emitFile({
					type: "asset",
					fileName: "sw.js",
					source: worker
						.replace(
							'const cacheName = "";',
							`const cacheName = "tern-shell-${id}";`,
						)
						.replace(
							"const assets = [];",
							`const assets = ${JSON.stringify(assets)};`,
						),
				});
			},
		},
	};
}

/**
 * The files of packages that go into a stylesheet by its `@import`s. The build knows of none
 * of them, since Tailwind puts them in before it looks.
 */
function importedBy(stylesheet: string): string[] {
	const imports = readFileSync(stylesheet, "utf8").matchAll(
		/@import\s+(?:url\()?["']([^"']+)/g,
	);
	return [...imports].flatMap(([, path]) =>
		path.startsWith(".")
			? importedBy(resolve(dirname(stylesheet), path))
			: `node_modules/${path}`,
	);
}

/**
 * Writes the license and notice files of the npm packages that are in the
 * build. Vite's `build.license` leaves out notices, and lists a package without
 * a license text as if nothing were missing.
 */
function licenses(): Plugin {
	return {
		name: "tern-licenses",
		apply: "build",
		generateBundle: {
			order: "post",
			handler(_options, bundle) {
				const modules = Object.values(bundle).flatMap((output) =>
					output.type === "chunk" ? output.moduleIds : output.originalFileNames,
				);
				const sources = [
					...modules,
					...modules.filter((id) => id.endsWith(".css")).flatMap(importedBy),
				];
				// The innermost package of each path, which may be scoped.
				const folders = new Set<string>();
				for (const source of sources) {
					const [folder] =
						source.match(/^(.*\/)?node_modules\/(@[^/]+\/)?[^/]+/) ?? [];
					if (folder) {
						folders.add(resolve(this.environment.config.root, folder));
					}
				}
				const sections = [...folders].map((folder) => {
					const { name, version, license } = JSON.parse(
						readFileSync(resolve(folder, "package.json"), "utf8"),
					);
					const read = (names: RegExp) =>
						readdirSync(folder, { withFileTypes: true })
							.filter((entry) => entry.isFile() && names.test(entry.name))
							.map((entry) => entry.name)
							.sort()
							.map((file) => readFileSync(resolve(folder, file), "utf8").trim())
							.filter(Boolean);
					const texts = read(/^(licen[cs]e|copying)/i);
					if (!license || texts.length === 0) {
						this.error(
							`${name} ${version} is in the web client, but its package has no ${license ? "license text" : "license in package.json"}. tern cannot ship it without one.`,
						);
					}
					return [
						`${name} ${version} (${license})`,
						...texts,
						...read(/^notice/i),
					].join("\n\n");
				});
				this.emitFile({
					type: "asset",
					fileName: "THIRD-PARTY-LICENSES.txt",
					source: `${[
						"The tern web client includes the npm packages below, under these licenses.",
						...sections.sort(),
					].join(`\n\n${"-".repeat(80)}\n\n`)}\n`,
				});
			},
		},
	};
}

// `--mode state` builds the page that runs the desktop's rules in the browser, and nothing that
// ships. TERN_WEB_STATE=1, which scripts/bundle-web.sh takes, adds that page to the client
// (docs/web.md, "In a package").
export default defineConfig(({ mode }) => ({
	plugins: [tailwindcss(), ...(mode === "state" ? [] : [pwa(), licenses()])],
	// The page that measures is served under a folder of its own.
	...(mode === "state" && { base: "./" }),
	build: {
		assetsInlineLimit: 0,
		manifest: true,
		...(mode === "state" && { outDir: "dist-state" }),
		rolldownOptions: {
			...(mode === "state" && { input: ["state.html", "measure.html"] }),
			...(mode !== "state" &&
				process.env.TERN_WEB_STATE === "1" && {
					input: ["index.html", "state.html"],
				}),
			onLog(level, log, report) {
				// Base UI marks its modules for React's server components, which tern has none of.
				if (log.code !== "MODULE_LEVEL_DIRECTIVE") report(level, log);
			},
		},
	},
	server: {
		host: "127.0.0.1",
		fs: {
			allow: [
				".",
				"../assets/icons",
				"../crates/providers-view/assets/providers",
			],
		},
		proxy: {
			"^/\\.well-known/tern/environment$": "http://127.0.0.1:4319",
			"^/oauth/token$": "http://127.0.0.1:4319",
			"^/api/auth/websocket-ticket/rpc$": "http://127.0.0.1:4319",
			"^/api/orchestration/threads/": "http://127.0.0.1:4319",
			"^/api/assets/": "http://127.0.0.1:4319",
			"^/ws(?:\\?|$)": { target: "ws://127.0.0.1:4319", ws: true },
		},
	},
}));
