// Sky by NEXCORE; Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { once } from 'node:events';

const TOKEN = 'synthetic_cli_token_123456789';
const entry = path.resolve(process.env.SKY_UI_TEST_ROOT, 'integrations/browser/browser-host.mjs');

async function freePort() {
  const server = net.createServer();
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return port;
}

async function launch(t, { hangClose = false } = {}) {
  const directory = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'sky-browser-cli-test-')));
  await fs.chmod(directory, 0o700);
  t.after(() => fs.rm(directory, { recursive: true, force: true }));
  const eventsPath = path.join(directory, 'events.jsonl');
  const playwright = path.join(directory, 'playwright-mock.mjs');
  const jev = path.join(directory, 'jev-mock.mjs');
  await fs.writeFile(jev, `
    export const chooseBrowserNode = () => { throw new Error('No advice expected'); };
    export const localAsk = () => { throw new Error('No model expected'); };
    export const safeBrowserClick = () => { throw new Error('No action expected'); };
  `, { mode: 0o600 });
  await fs.writeFile(playwright, `
    import { EventEmitter } from 'node:events';
    import { appendFileSync } from 'node:fs';
    const record = event => appendFileSync(${JSON.stringify(eventsPath)}, JSON.stringify(event) + '\\n');
    const page = new EventEmitter();
    let url = 'about:blank';
    page.mainFrame = () => page;
    page.url = () => url;
    page.goto = async value => { record('goto'); url = value; };
    page.route = async () => record('page.route');
    page.unroute = async () => record('page.unroute');
    page.content = async () => { throw new Error('SYNTHETIC_CAPTURE_UNAVAILABLE'); };
    const context = new EventEmitter();
    context.route = async () => record('context.route');
    context.routeWebSocket = async () => record('context.ws');
    context.newPage = async () => { record('newPage'); return page; };
    context.close = async () => { record('context.close'); ${hangClose ? 'return await new Promise(() => {});' : ''} };
    const browser = { newContext: async () => context, close: async () => record('browser.close') };
    export const chromium = {
      launchServer: async options => {
        if (Object.values(options.env).some(value => value === ${JSON.stringify(TOKEN)})) throw new Error('Token leaked');
        record('launch');
        return { wsEndpoint: () => 'ws://127.0.0.1/synthetic',
          process: () => ({ kill: signal => record('kill.' + signal) }),
          close: async () => record('server.close'), kill: async () => record('server.kill') };
      },
      connect: async () => browser
    };
  `, { mode: 0o600 });
  const port = await freePort();
  const profile = path.join(directory, 'profile.json');
  const configPath = path.join(directory, 'config.json');
  await fs.writeFile(configPath, JSON.stringify({ schema_version: 1, host: 'cli-h1', surface: 'cli-s1', action: 'click',
    destinations: ['http://127.0.0.1:9000/start'], start_url: 'http://127.0.0.1:9000/start', goal: 'Approved link',
    marker: 'DONE', expires_at: Math.floor(Date.now() / 1000) + 30, port, auth_env: 'SKY_UI_TOKEN',
    profile_path: profile, jev_module: jev, playwright_module: playwright, timeout_ms: 1000 }), { mode: 0o600 });
  const child = spawn(process.execPath, [entry, configPath], {
    env: { PATH: process.env.PATH, HOME: directory, SKY_UI_TOKEN: TOKEN }, stdio: ['ignore', 'pipe', 'pipe']
  });
  t.after(() => { if (child.exitCode === null) child.kill('SIGKILL'); });
  let stdout = '', stderr = '';
  child.stdout.on('data', chunk => { stdout += chunk; });
  child.stderr.on('data', chunk => { stderr += chunk; });
  const exit = once(child, 'exit');
  const deadline = Date.now() + 5000;
  while (!stdout.includes('\n') && child.exitCode === null && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  assert.ok(stdout.includes('\n'), `No synthetic readiness; status=${child.exitCode}; stderr=${stderr}`);
  const ready = JSON.parse(stdout);
  assert.deepEqual(ready, { ok: true, profile_path: profile, port });
  assert.equal(stdout.includes(TOKEN), false);
  return { child, exit, port, profile, eventsPath, get output() { return stdout + stderr; } };
}

test('runnable CLI prints no token, serves real authenticated bridge and cleans up on SIGTERM', { timeout: 10000 }, async t => {
  const f = await launch(t);
  const endpoint = `http://127.0.0.1:${f.port}/sky-ui`;
  const body = JSON.stringify({ action: 'observe', kind: 'browser', host: 'cli-h1', surface: 'cli-s1' });
  const denied = await fetch(endpoint, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body });
  assert.equal(denied.status, 403);
  assert.equal((await denied.json()).acted, false);
  const authenticated = await fetch(endpoint, { method: 'POST', headers: {
    'Content-Type': 'application/json', Authorization: `Bearer ${TOKEN}` }, body });
  assert.equal(authenticated.status, 200);
  assert.deepEqual(await authenticated.json(), { acted: false, code: 'UI_BACKEND_UNAVAILABLE' });
  assert.equal((await fs.stat(f.profile)).mode & 0o777, 0o600);
  f.child.kill('SIGTERM');
  assert.deepEqual(await f.exit, [0, null]);
  await assert.rejects(fs.access(f.profile));
  assert.equal(f.output.includes(TOKEN), false);
  const events = (await fs.readFile(f.eventsPath, 'utf8')).trim().split('\n').map(JSON.parse);
  assert.ok(events.indexOf('context.route') < events.indexOf('newPage'));
  assert.ok(events.indexOf('context.ws') < events.indexOf('goto'));
  assert.ok(events.includes('kill.SIGTERM'));
  assert.ok(events.includes('server.close'));
  await assert.rejects(fetch(endpoint, { signal: AbortSignal.timeout(1000) }));
});

test('CLI SIGINT shutdown exits within its bound even when synthetic context close hangs', { timeout: 10000 }, async t => {
  const f = await launch(t, { hangClose: true });
  const start = performance.now();
  f.child.kill('SIGINT');
  assert.deepEqual(await f.exit, [1, null]);
  assert.ok(performance.now() - start < 5000);
  await assert.rejects(fs.access(f.profile));
  const events = await fs.readFile(f.eventsPath, 'utf8');
  assert.match(events, /kill.SIGKILL/);
  assert.match(events, /server.kill/);
  assert.equal(f.output.includes(TOKEN), false);
});
