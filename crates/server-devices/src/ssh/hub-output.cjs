// The detached process drains hub output after the SSH bootstrap exits. Only
// its startup IPC carries the token. The hub never gets a descriptor to the log.
const fs = require('node:fs');
const { spawn } = require('node:child_process');

const [logFile, ...args] = process.argv.slice(1);
const log = fs.openSync(logFile, 'a', 0o600);
fs.fchmodSync(log, 0o600);
const hub = spawn(process.execPath, args, { stdio: ['ignore', 'pipe', 'pipe'] });
const announce = message => {
  if (process.connected) process.send(message, () => {});
};
let adopted = false;
process.on('message', message => { adopted = message?.adopt === true; });
process.on('disconnect', () => { if (!adopted) hub.kill(); });
hub.once('spawn', () => announce({ pid: hub.pid }));

const maxLine = 16 * 1024;
const maxStartup = 64 * 1024;
const pending = [];
let pendingLength = 0;
let token;
const writeLine = line => {
  let redacted = line.replace(/\btoken=[^\s&#"']*/gi, 'token=[redacted]');
  if (token) redacted = redacted.replaceAll(token, '[redacted]');
  fs.writeSync(log, redacted + '\n');
};
const flush = () => {
  for (const line of pending) writeLine(line);
  pending.length = 0;
};
const consume = line => {
  if (!token) {
    token = /\btoken=([\w.~-]+)/.exec(line)?.[1];
    if (token) {
      flush();
      announce({ token });
    } else {
      if (pendingLength + line.length + 1 <= maxStartup) {
        pending.push(line);
        pendingLength += line.length + 1;
      }
      return;
    }
  }
  writeLine(line);
};

for (const output of [hub.stdout, hub.stderr]) {
  let line = '';
  let overflow = false;
  output.setEncoding('utf8');
  output.on('data', chunk => {
    let start = 0;
    while (start < chunk.length) {
      const newline = chunk.indexOf('\n', start);
      const end = newline === -1 ? chunk.length : newline;
      if (!overflow && line.length + end - start <= maxLine) {
        line += chunk.slice(start, end);
      } else {
        overflow = true;
        line = '';
      }
      if (newline === -1) break;
      if (!overflow) consume(line);
      line = '';
      overflow = false;
      start = newline + 1;
    }
  });
  output.on('end', () => { if (!overflow && line) consume(line); });
}

hub.once('error', () => consume('The device hub could not start.'));
hub.once('close', (code, signal) => {
  flush();
  fs.closeSync(log);
  if (process.connected) process.disconnect();
  process.exitCode = code ?? (signal ? 1 : 0);
});
