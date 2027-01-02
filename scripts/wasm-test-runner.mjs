#!/usr/bin/env node
// Runs a crate's tests as WebAssembly, in Node. Cargo starts it for each test program:
//
//     CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER="node $PWD/scripts/wasm-test-runner.mjs" \
//     WASM_BINDGEN=<path> cargo test -p tern-state --lib --target wasm32-unknown-unknown
//
// The tests are the plain ones that also run natively. wasm-bindgen's own runner finds only tests
// marked for it. Rust's test harness runs on this target too, one test after another, but has
// nowhere to write. So this says how it ended: a test that fails ends the program, and the stack
// names it. Those after it have not run then.

import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";

const [program] = process.argv.slice(2);
if (!program) {
	console.error("usage: scripts/wasm-test-runner.mjs <test program>.wasm");
	process.exit(2);
}

/** The harness's `main`, ready to run. */
function load() {
	const compiled = new WebAssembly.Module(readFileSync(program));
	// A crate without wasm-bindgen under it, such as tern-explorer, asks nothing of JavaScript, and
	// wasm-bindgen refuses a program that has nothing of its own.
	if (WebAssembly.Module.imports(compiled).length === 0) {
		const { exports } = new WebAssembly.Instance(compiled);
		return () => exports.main(0, 0);
	}
	const bindgen = process.env.WASM_BINDGEN || "wasm-bindgen";
	const made = spawnSync(
		bindgen,
		["--target", "nodejs", "--no-typescript", "--out-dir", folder, "--out-name", "test", program],
		{ stdio: ["ignore", "inherit", "inherit"] },
	);
	if (made.error) throw new Error(`${bindgen} did not start (${made.error.message}). Set WASM_BINDGEN to it.`);
	if (made.status !== 0) throw new Error(`${bindgen} failed`);
	// It gives a page the functions marked for it alone, and the harness's `main` is not.
	const module = join(folder, "test.js");
	writeFileSync(module, `${readFileSync(module, "utf8")}\nexports.main = () => wasm.main(0, 0);\n`);
	return createRequire(import.meta.url)(module).main;
}

// The test is further down the stack than the ten frames Node keeps.
Error.stackTraceLimit = 100;
const folder = mkdtempSync(join(tmpdir(), "tern-wasm-test-"));
let failed = false;
try {
	const main = load();
	const began = performance.now();
	const status = main();
	if (status !== 0) throw new Error(`the tests ended with ${status}`);
	console.log(`${basename(program)}: passed in ${Math.round(performance.now() - began)} ms`);
} catch (error) {
	failed = true;
	const stack = String(error?.stack ?? error).split("\n");
	// Of the many frames only those in tern's own crates lead to the test. wasm-bindgen writes their
	// names out. Without it they are as the compiler encodes them, `_RNvN…13tern_explorer5order…`.
	const own = stack.flatMap((line) => line.match(/\.wasm\.(?:_RNv[NM]\S*?)?(<?tern_\S+)/)?.[1] ?? []);
	console.error([stack[0], ...own.map((name) => `    in ${name}`)].join("\n"));
} finally {
	rmSync(folder, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
