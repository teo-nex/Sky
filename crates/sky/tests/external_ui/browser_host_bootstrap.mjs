// Sky by NEXCORE; Created by Teo; Copyright (c) 2026 Teo; SPDX-License-Identifier: MPL-2.0
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { EventEmitter } from 'node:events';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
const { startBrowserHost, readBrowserHostConfig } = await import(pathToFileURL(
  path.resolve(process.env.SKY_UI_TEST_ROOT, 'integrations/browser/browser-host.mjs')
));

const TOKEN = 'synthetic_host_token_123456789';
const never = () => new Promise(() => {});

async function fixture(t, options = {}) {
  const temporary = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), 'sky-browser-host-test-')));
  await fs.chmod(temporary, 0o700);
  t.after(() => fs.rm(temporary, { recursive: true, force: true }));
  const modulePath = path.join(temporary, 'trusted.mjs');
  await fs.writeFile(modulePath, '// synthetic trusted module\n', { mode: 0o600 });
  const config = { schema_version: 1, host: 'local-h1', surface: 'local-s1', action: 'click',
    destinations: ['https://example.test/start', 'https://example.test/done'], start_url: 'https://example.test/start',
    goal: 'Open the approved destination', marker: 'DONE', expires_at: Math.floor(Date.now() / 1000) + 60,
    port: 4318, auth_env: 'SKY_UI_TOKEN', profile_path: path.join(temporary, 'profile.json'),
    jev_module: modulePath, timeout_ms: 1000 };
  const events = [];
  const page = new EventEmitter();
  const mainFrame = {};
  let currentUrl = 'about:blank';
  page.mainFrame = () => mainFrame;
  page.url = () => currentUrl;
  page.route = async (_pattern, handler) => { events.push('page.route'); page.requestRoute = handler; };
  page.unroute = async () => { events.push('page.unroute'); };
  page.goto = async (url, gotoOptions) => {
    events.push('page.goto');
    page.gotoOptions = gotoOptions;
    if (options.failGoto) throw new Error(TOKEN);
    currentUrl = options.redirect ?? url;
  };
  const context = new EventEmitter();
  context.route = async (_pattern, handler) => { events.push('context.route'); context.requestRoute = handler; };
  context.routeWebSocket = async (_pattern, handler) => { events.push('context.ws'); context.socketRoute = handler; };
  if (options.noWs) delete context.routeWebSocket;
  context.newPage = async () => { events.push('context.page'); return page; };
  context.close = async () => { events.push('context.close'); };
  const browser = {
    newContext: async contextOptions => { events.push('browser.context'); context.options = contextOptions; return context; },
    close: async () => { events.push('browser.close'); }
  };
  const server = {
    wsEndpoint: () => 'ws://127.0.0.1:12345/synthetic-private-endpoint',
    process: () => ({ kill: signal => events.push(`child.kill.${signal}`) }),
    close: async () => { events.push('server.close'); }
  };
  const chromium = {
    launchServer: async launchOptions => { events.push('launch'); server.options = launchOptions; return server; },
    connect: async (endpoint, connectOptions) => {
      events.push('connect'); assert.equal(endpoint, server.wsEndpoint()); assert.equal(connectOptions.timeout, 1000);
      return browser;
    }
  };
  const ui = { chooseBrowserNode: async () => { throw new Error('No advice expected'); },
    localAsk: async () => { throw new Error('No model expected'); }, safeBrowserClick: async () => {}, safeBrowserSetValue: async () => {} };
  let bridgeOptions;
  const dependencies = { chromium, ui, env: { SKY_UI_TOKEN: TOKEN, PATH: '/usr/bin', HOME: temporary,
    OPENAI_API_KEY: 'synthetic_model_key', OTHER_SECRET: 'synthetic_private_value' }, shutdown_ms: 40,
    startBridge: async value => {
      events.push('bridge.start'); bridgeOptions = value;
      if (options.failBridge) throw new Error(TOKEN);
      return { port: value.port, close: async () => {
        events.push('bridge.close');
        if (options.hangClose) return await never();
        await value.surfaces[0].engine.close();
      } };
    } };
  return { temporary, config, dependencies, events, page, context, server, get bridgeOptions() { return bridgeOptions; } };
}

test('actual exported host installs isolation before page/navigation and writes one private grant', async t => {
  const f = await fixture(t);
  const host = await startBrowserHost(f.config, f.dependencies);
  t.after(() => host.close());
  assert.deepEqual(f.events.slice(0, 8), ['launch', 'connect', 'browser.context', 'context.route', 'context.ws', 'context.page', 'page.route', 'page.goto']);
  assert.deepEqual(f.context.options, { acceptDownloads: false, serviceWorkers: 'block', permissions: [] });
  assert.equal(f.server.options.host, '127.0.0.1');
  assert.equal(f.server.options.port, 0);
  assert.equal(f.server.options.headless, true);
  assert.equal(f.server.options.chromiumSandbox, true);
  assert.deepEqual(f.server.options.env, { PATH: '/usr/bin', HOME: f.temporary });
  assert.equal(f.page.gotoOptions.waitUntil, 'domcontentloaded');
  assert.equal(f.bridgeOptions.token, TOKEN);
  const bytes = await fs.readFile(host.profile_path, 'utf8');
  assert.equal(bytes.includes(TOKEN), false);
  const [profile] = JSON.parse(bytes);
  assert.deepEqual(profile.grant.actions, ['click']);
  assert.deepEqual(profile.grant.destinations, f.config.destinations);
  assert.equal(profile.auth_env, 'SKY_UI_TOKEN');
  assert.equal(profile.endpoint, 'http://127.0.0.1:4318/sky-ui');
  assert.equal((await fs.stat(host.profile_path)).mode & 0o777, 0o600);
  assert.deepEqual(await host.close(), { clean: true });
  assert.strictEqual(host.close(), host.close());
  await assert.rejects(fs.access(host.profile_path));
  assert.ok(f.events.indexOf('bridge.close') < f.events.indexOf('context.close'));
  assert.ok(f.events.indexOf('page.unroute') < f.events.indexOf('context.close'));
  assert.ok(f.events.indexOf('context.close') < f.events.indexOf('server.close'));
  assert.deepEqual(await host.closed, { clean: true });
});

test('context denies pre-page, unapproved, subframe, popup and worker requests; allows only owned main frame exact URL', async t => {
  const f = await fixture(t);
  let beforePage;
  const originalNewPage = f.context.newPage;
  f.context.newPage = async () => {
    const route = routeFor('https://example.test/start', {});
    await f.context.requestRoute(route);
    beforePage = route.result;
    return originalNewPage();
  };
  const host = await startBrowserHost(f.config, f.dependencies);
  t.after(() => host.close());
  assert.equal(beforePage, 'abort');
  for (const [url, frame, expected] of [
    ['https://example.test/start', f.page.mainFrame(), 'continue'],
    ['https://example.test/start?x=1', f.page.mainFrame(), 'abort'],
    ['https://other.test/start', f.page.mainFrame(), 'abort'],
    ['https://example.test/done', {}, 'abort'],
    ['https://example.test/start', null, 'abort']
  ]) {
    const route = routeFor(url, frame);
    await f.context.requestRoute(route);
    assert.equal(route.result, expected);
  }
  let wsClosed = 0;
  f.context.socketRoute({ close: () => { wsClosed++; } });
  assert.equal(wsClosed, 1);
  let popupClosed = 0, downloadCancelled = 0;
  f.context.emit('page', { close: async () => { popupClosed++; } });
  f.page.emit('download', { cancel: async () => { downloadCancelled++; } });
  assert.equal(popupClosed, 1);
  assert.ok(downloadCancelled >= 1);
  await host.close();
  const route = routeFor(f.config.start_url, f.page.mainFrame());
  await f.context.requestRoute(route);
  assert.equal(route.result, 'abort');
});

function routeFor(url, frame) {
  return { result: null, request() { return { url: () => url, frame: () => {
    if (frame === null) throw new Error('Worker has no frame');
    return frame;
  } }; }, async abort() { this.result = 'abort'; }, async continue() { this.result = 'continue'; } };
}

test('set_value selects the existing form engine and a single action grant', async t => {
  const f = await fixture(t);
  f.config.action = 'set_value';
  delete f.dependencies.ui.safeBrowserClick;
  const host = await startBrowserHost(f.config, f.dependencies);
  t.after(() => host.close());
  const [profile] = JSON.parse(await fs.readFile(host.profile_path, 'utf8'));
  assert.deepEqual(profile.grant.actions, ['set_value']);
  assert.equal(typeof f.bridgeOptions.surfaces[0].engine.observe, 'function');
  assert.equal(f.page.listenerCount('framenavigated'), 1);
});

for (const [name, change] of [
  ['unknown field', f => { f.config.authority = 'all'; }],
  ['URL outside exact list', f => { f.config.start_url = 'https://other.test/'; }],
  ['query URL', f => { f.config.destinations = ['https://example.test/start?x=1']; f.config.start_url = f.config.destinations[0]; }],
  ['wildcard', f => { f.config.destinations = ['https://example.test/*']; f.config.start_url = f.config.destinations[0]; }],
  ['duplicate URL', f => { f.config.destinations.push(f.config.start_url); }],
  ['missing token', f => { delete f.dependencies.env.SKY_UI_TOKEN; }],
  ['invalid token', f => { f.dependencies.env.SKY_UI_TOKEN = 'too short'; }],
  ['bad auth env', f => { f.config.auth_env = 'PATH'; }],
  ['expired', f => { f.config.expires_at = 1; }],
  ['excess lifetime', f => { f.config.expires_at += 3600; }],
  ['relative profile', f => { f.config.profile_path = 'profile.json'; }],
  ['relative Jev module', f => { f.config.jev_module = './ui.mjs'; }],
  ['noncanonical path', f => { f.config.profile_path = f.temporary + '/../profile.json'; }],
  ['multiple actions', f => { f.config.action = ['click', 'set_value']; }],
  ['token in marker', f => { f.config.marker = TOKEN; }],
  ['missing Jev function', f => { delete f.dependencies.ui.safeBrowserClick; }]
]) {
  test(`denies ${name} before launching Chromium`, async t => {
    const f = await fixture(t);
    change(f);
    await assert.rejects(startBrowserHost(f.config, f.dependencies), /BROWSER_HOST_DENIED/);
    assert.deepEqual(f.events, []);
  });
}

test('rejects permissive profile directory and module; exclusive existing profile is preserved', async t => {
  const f = await fixture(t);
  await fs.chmod(f.temporary, 0o755);
  await assert.rejects(startBrowserHost(f.config, f.dependencies));
  await fs.chmod(f.temporary, 0o700);
  await fs.chmod(f.config.jev_module, 0o666);
  await assert.rejects(startBrowserHost(f.config, f.dependencies));
  await fs.chmod(f.config.jev_module, 0o600);
  await fs.writeFile(f.config.profile_path, 'preserve-existing', { mode: 0o600 });
  await assert.rejects(startBrowserHost(f.config, f.dependencies));
  assert.equal(await fs.readFile(f.config.profile_path, 'utf8'), 'preserve-existing');
  assert.deepEqual(f.events, []);
});

test('rejects symlink module/profile and symlink ancestor without replacing targets', async t => {
  const f = await fixture(t);
  const link = path.join(f.temporary, 'module-link.mjs');
  await fs.symlink(f.config.jev_module, link);
  await assert.rejects(startBrowserHost({ ...f.config, jev_module: link }, f.dependencies));
  await fs.symlink(f.config.jev_module, f.config.profile_path);
  await assert.rejects(startBrowserHost(f.config, f.dependencies));
  assert.equal(await fs.readFile(f.config.jev_module, 'utf8'), '// synthetic trusted module\n');
  const alias = path.join(f.temporary, 'alias');
  await fs.symlink(f.temporary, alias);
  await assert.rejects(startBrowserHost({ ...f.config, profile_path: path.join(alias, 'other.json') }, f.dependencies));
  assert.deepEqual(f.events, []);
});

for (const options of [{ failGoto: true }, { failBridge: true }, { noWs: true }, { redirect: 'https://example.test/done' }]) {
  test(`failed startup cleans all acquired resources: ${JSON.stringify(options)}`, async t => {
    const f = await fixture(t, options);
    await assert.rejects(startBrowserHost(f.config, f.dependencies), error => error.message === 'BROWSER_HOST_DENIED');
    await assert.rejects(fs.access(f.config.profile_path));
    assert.ok(f.events.includes('context.close'));
    assert.ok(f.events.includes('browser.close'));
    assert.ok(f.events.includes('server.close'));
    if (options.noWs) assert.equal(f.events.includes('context.page'), false);
  });
}

test('hanging bridge shutdown is bounded and kills only its own child', async t => {
  const f = await fixture(t, { hangClose: true });
  const host = await startBrowserHost(f.config, f.dependencies);
  const start = performance.now();
  assert.deepEqual(await host.close(), { clean: false });
  assert.ok(performance.now() - start < 1000);
  assert.deepEqual(f.events.filter(event => event.startsWith('child.kill.')), ['child.kill.SIGKILL']);
  await assert.rejects(fs.access(f.config.profile_path));
});

test('cleanup never unlinks a replaced profile', async t => {
  const f = await fixture(t);
  const host = await startBrowserHost(f.config, f.dependencies);
  await fs.rename(f.config.profile_path, path.join(f.temporary, 'original.json'));
  await fs.writeFile(f.config.profile_path, 'replacement', { mode: 0o600 });
  await host.close();
  assert.equal(await fs.readFile(f.config.profile_path, 'utf8'), 'replacement');
});

test('startup rejects a profile whose protection changes before publication', async t => {
  const f = await fixture(t);
  const startBridge = f.dependencies.startBridge;
  f.dependencies.startBridge = async options => {
    await fs.chmod(f.config.profile_path, 0o644);
    return startBridge(options);
  };
  await assert.rejects(startBrowserHost(f.config, f.dependencies), /BROWSER_HOST_DENIED/);
  await assert.rejects(fs.access(f.config.profile_path));
  assert.ok(f.events.includes('server.close'));
});

test('short expiry closes the host and removes its profile', async t => {
  const f = await fixture(t);
  f.config.expires_at = Math.floor(Date.now() / 1000) + 1;
  const host = await startBrowserHost(f.config, f.dependencies);
  const keepAlive = setTimeout(() => {}, 1500);
  t.after(() => clearTimeout(keepAlive));
  assert.deepEqual(await host.closed, { clean: true });
  await assert.rejects(fs.access(f.config.profile_path));
});

test('aborted startup does not launch; later abort terminates owned child and shutdown cleans profile', async t => {
  const f = await fixture(t);
  const controller = new AbortController();
  controller.abort();
  await assert.rejects(startBrowserHost(f.config, { ...f.dependencies, signal: controller.signal }));
  assert.deepEqual(f.events, []);
  await assert.rejects(fs.access(f.config.profile_path));
  const active = new AbortController();
  const host = await startBrowserHost(f.config, { ...f.dependencies, signal: active.signal });
  active.abort();
  assert.ok(f.events.includes('child.kill.SIGTERM'));
  await host.close();
  await assert.rejects(fs.access(f.config.profile_path));
});

test('config reader accepts only protected canonical bounded JSON', async t => {
  const f = await fixture(t);
  const configPath = path.join(f.temporary, 'config.json');
  await fs.writeFile(configPath, JSON.stringify(f.config), { mode: 0o600 });
  assert.equal((await readBrowserHostConfig(configPath)).action, 'click');
  await fs.chmod(configPath, 0o644);
  await assert.rejects(readBrowserHostConfig(configPath));
  await fs.chmod(configPath, 0o600);
  await fs.writeFile(configPath, '{invalid JSON');
  await assert.rejects(readBrowserHostConfig(configPath));
  await fs.writeFile(configPath, ' '.repeat(16385));
  await assert.rejects(readBrowserHostConfig(configPath));
});

test('CLI help starts no modules/browser and invalid invocation emits no secret or raw error', () => {
  const entry = path.resolve(process.env.SKY_UI_TEST_ROOT, 'integrations/browser/browser-host.mjs');
  const help = spawnSync(process.execPath, [entry, '--help'], { encoding: 'utf8', timeout: 5000 });
  assert.equal(help.status, 0);
  assert.match(help.stdout, /Usage:/);
  assert.equal(help.stderr, '');
  const invalid = spawnSync(process.execPath, [entry, '/nonexistent/' + TOKEN], { encoding: 'utf8', timeout: 5000 });
  assert.equal(invalid.status, 1);
  assert.equal(invalid.stderr, 'BROWSER_HOST_DENIED\n');
  assert.equal(invalid.stdout, '');
});
