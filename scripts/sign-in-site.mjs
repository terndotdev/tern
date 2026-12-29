// A test site for what a browser does with CORS, cookies, sign-ins, storage and questions
// (docs/browser-sign-in.md): an app, its API and a made-up sign-in provider on two sites, over HTTP
// and over HTTPS with a certificate it signs for itself. Open it in any browser, or in tern's browser
// tab, and press what to try. It listens on loopback alone, on the same four ports each time, so
// what a browser kept is there after a restart of it. Nothing on it takes a password.
//
// usage: node scripts/sign-in-site.mjs [--port <first of four>] [--lan <origin>]
// --lan names an address of the local network, such as http://192.168.0.10:5000, that something else
// forwards to the site's API, to try a request to one.
import { parseArgs } from "node:util";
import { startSite } from "./sign-in-site/site.mjs";

const { values } = parseArgs({ options: { port: { type: "string", default: "4480" }, lan: { type: "string" } } });
const first = Number(values.port);
if (!Number.isInteger(first) || first < 1 || first > 65_532) {
  console.error(`${values.port} is not a port with three more after it. Pass one from 1 to 65532.`);
  process.exit(2);
}
try {
  const { origins } = await startSite({ ports: [first, first + 1, first + 2, first + 3], lan: values.lan });
  console.log(`The sign-in test site is open. Press Ctrl-C to close it.\n  ${origins.http.app}\n  ${origins.https.app} (signed by itself, so a browser warns)`);
} catch (error) {
  const taken = error.code === "EADDRINUSE" ? `Port ${error.port} is taken. Pass --port with another.` : error.message;
  console.error(`The sign-in test site did not start. ${taken}`);
  process.exit(1);
}
