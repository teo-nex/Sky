// Sky by NEXCORE · Created by Teo · SPDX-License-Identifier: MPL-2.0
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

// The v177 test snapshot contains the adapter suites. The JS SDK/Jev host
// itself is supplied by the operator. A configured root must load successfully.
export async function externalSuite(name) {
  if (process.env.SKY_UI_TEST_ROOT) {
    await import(new URL(`../external_ui/${name}.mjs`, import.meta.url));
  } else {
    test.skip(`${name} external JS adapter (set SKY_UI_TEST_ROOT to its checkout)`, () => {});
  }
}

let binary;
export function skyBinary() {
  if (binary) return binary;
  if (process.env.SKY_UI_TEST_BINARY) {
    binary = path.resolve(process.env.SKY_UI_TEST_BINARY);
  } else {
    const manifest = fileURLToPath(new URL('../../Cargo.toml', import.meta.url));
    const build = spawnSync(process.env.CARGO || 'cargo', [
      'build', '--locked', '--manifest-path', manifest, '--bin', 'sky', '--message-format=json'
    ], { encoding: 'utf8' });
    if (build.error) throw build.error;
    assert.equal(build.status, 0, build.stderr);
    const targets = build.stdout.trim().split('\n').map(line => JSON.parse(line));
    binary = targets.find(record => record.target?.name === 'sky' && record.executable)?.executable;
    assert.ok(binary, 'Cargo must report the built sky executable');
  }
  return binary;
}

export const binding = { kind: 'browser', host: 'fixture', surface: 'page' };
export function configuration(port, backendPort) {
  return {
    port, backend_port: backendPort, token: 'public_fixture_client_token',
    backend_token: 'internal_fixture_relay_key', timeout_ms: 2000,
    expires_at: Math.floor(Date.now() / 1000) + 60, bindings: [binding]
  };
}

async function listen(server) {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return server.address().port;
}

export async function launchHost(t) {
  const calls = [];
  const backend = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    calls.push({ authorization: req.headers.authorization, path: req.url,
      body: JSON.parse(Buffer.concat(chunks).toString('utf8')) });
    const body = JSON.stringify({ acted: true, code: 'UI_ACTED' });
    res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(body), Connection: 'close' });
    res.end(body);
  });
  const backendPort = await listen(backend);
  t.after(() => new Promise(resolve => backend.close(resolve)));
  const reservation = createServer();
  const port = await listen(reservation);
  await new Promise(resolve => reservation.close(resolve));
  const config = configuration(port, backendPort);
  const child = spawn(skyBinary(), ['ui-host'], { stdio: 'pipe', timeout: 10000, killSignal: 'SIGKILL' });
  const exit = once(child, 'close');
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exit;
  });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let diagnostics = '';
  child.stderr.setEncoding('utf8').on('data', chunk => { diagnostics += chunk; });
  child.stdin.write(JSON.stringify(config) + '\n');
  const ready = await lines.next();
  assert.equal(ready.done, false, diagnostics);
  assert.deepEqual(JSON.parse(ready.value), { status: 'ready', port });
  return { calls, config,
    async post(value, token = config.token) {
      return fetch(`http://127.0.0.1:${port}/sky-ui`, { method: 'POST',
        headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + token },
        body: JSON.stringify(value), signal: AbortSignal.timeout(4000) });
    },
    async stop() {
      child.stdin.end('stop\n');
      assert.deepEqual(JSON.parse((await lines.next()).value), { status: 'closed' });
      assert.deepEqual(await exit, [0, null]);
      assert.equal(diagnostics, '');
    }
  };
}
