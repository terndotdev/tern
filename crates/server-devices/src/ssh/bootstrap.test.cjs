const assert = require('node:assert/strict');
const { execFile } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: sleep } = require('node:timers/promises');
const { test } = require('node:test');
const { promisify } = require('node:util');

const exec = promisify(execFile);
const owner = 'aabbccddeeff001122334455';
const hubVersion = '0.26.1';
const token = 'fake-session-token';
const entry = String.raw`
import { createServer } from 'node:http';
import { existsSync } from 'node:fs';

const port = Number(process.argv[process.argv.indexOf('--port') + 1]);
const token = 'fake-session-token';
createServer((request, response) => response.end('ready')).listen(port, '127.0.0.1', () => {
  process.stdout.write('Startup diagnostic ' + token + '\n');
  process.stderr.write('Ignored long line ' + 'x'.repeat(20000) + token + '\n');
  process.stdout.write('http://127.0.0.1:' + port + '/?tok');
  setTimeout(() => process.stdout.write('en=' + token + '&source=test\n'), 10);
  const timer = setInterval(() => {
    if (!existsSync('after-bootstrap')) return;
    process.stderr.write('Late diagnostic ' + token + '\n');
    clearInterval(timer);
  }, 20);
});
`;

test('the SSH bootstrap sends the token privately and keeps diagnostics redacted', { timeout: 20000 }, async () => {
  const home = await fs.mkdtemp(path.join(os.tmpdir(), 'tern-ssh-output-'));
  const sdk = path.join(home, 'sdk');
  const root = path.join(home, '.tern/device');
  const state = path.join(root, 'hosts', owner);
  const install = path.join(root, 'tools', 'expo-device-hub@' + hubVersion);
  const hub = path.join(install, 'node_modules/expo-device-hub/dist/server/cli.mjs');
  const log = path.join(state, 'hub.redacted.log');
  const oldLog = path.join(state, 'hub.log');
  const [source, hubOutput] = await Promise.all(
    ['bootstrap.cjs', 'hub-output.cjs'].map(file => fs.readFile(path.join(__dirname, file), 'utf8'))
  );
  const run = async mode => {
    const inputs = { owner, mode, hubVersion, agentVersion: '0.21.41', hubOutput };
    const declarations = Object.entries(inputs).map(([key, value]) => 'const ' + key + ' = ' + JSON.stringify(value) + ';');
    return exec(process.execPath, ['--eval', declarations.join('\n') + '\n' + source], {
      cwd: home, env: { HOME: home, PATH: '/usr/bin:/bin', ANDROID_HOME: sdk }, timeout: 10000,
    });
  };
  try {
    await fs.mkdir(path.dirname(hub), { recursive: true });
    await fs.writeFile(hub, entry);
    await fs.writeFile(path.join(install, '.install-complete'), hubVersion);
    await fs.mkdir(state, { recursive: true });
    await fs.writeFile(oldLog, 'http://127.0.0.1/?token=old-fake-token\n');
    for (const tool of ['platform-tools/adb', 'emulator/emulator', 'cmdline-tools/latest/bin/avdmanager']) {
      const name = path.join(sdk, tool);
      await fs.mkdir(path.dirname(name), { recursive: true });
      await fs.writeFile(name, '#!/bin/sh\nexit 0\n', { mode: 0o700 });
    }

    const first = JSON.parse((await run('start')).stdout);
    assert.equal(first.hubToken, token);
    await assert.rejects(fs.access(oldLog), { code: 'ENOENT' });
    await fs.writeFile(path.join(state, 'after-bootstrap'), '');
    for (let tries = 0; tries < 100; tries++) {
      if ((await fs.readFile(log, 'utf8')).includes('Late diagnostic')) break;
      await sleep(20);
    }
    const contents = await fs.readFile(log, 'utf8');
    assert.match(contents, /Startup diagnostic \[redacted\]/);
    assert.match(contents, /token=\[redacted\]&source=test/);
    assert.match(contents, /Late diagnostic \[redacted\]/);
    assert.doesNotMatch(contents, /fake-session-token|Ignored long line/);
    const second = JSON.parse((await run('start')).stdout);
    assert.equal(second.hubPort, first.hubPort);
    assert.equal(second.hubToken, token);
  } finally {
    try {
      await run('stop');
    } finally {
      await fs.rm(home, { recursive: true, force: true });
    }
  }
});
