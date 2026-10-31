// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

import assert from 'node:assert/strict';
import { createServer } from 'node:net';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import test from 'node:test';

const root = process.env.SKY_UI_TEST_ROOT
  ? pathToFileURL(`${resolve(process.env.SKY_UI_TEST_ROOT)}/`)
  : new URL('../', import.meta.url);
const { createComputerSurface } = await import(new URL('integrations/desktop/computer-surface.mjs', root));
const { startUiBridge } = await import(new URL('integrations/browser/ui-host.mjs', root));

async function observeDesktop(line, action = 'click') {
  const payloads = [];
  let nativeActions = 0;
  const app = {
    async getAXState() { return `Window: "Public fixture", App: Fixture.\n1 ${line}`; },
    async click() { nativeActions++; throw new Error('Unexpected native action'); },
    async setValue() { nativeActions++; throw new Error('Unexpected native action'); }
  };
  const ui = {
    async chooseComputerElement(facade) {
      payloads.push((await facade.get_app_state({ app: 'Fixture' })).text);
      return { status: 'choose', index: 1, confidence: 1, presence: 1 };
    },
    async safeComputerClick() { throw new Error('Unexpected action'); },
    async safeComputerSetValue() { throw new Error('Unexpected action'); },
    async localAsk() { throw new Error('No model calls allowed'); }
  };
  const surface = await createComputerSurface(app, {
    ui, app_id: 'test.fixture', app_name: 'Fixture', window_title: 'Public fixture',
    host: 'fixture-host', surface: 'fixture-surface', action,
    goal: 'Inspect public fixture', marker: 'FIXTURE_DONE',
    expires_at: Math.floor(Date.now() / 1000) + 60
  });
  try {
    const result = await surface.observe({
      signal: new AbortController().signal, deadline: performance.now() + 5000
    });
    assert.equal(nativeActions, 0);
    return { result, payloads };
  } finally {
    await surface.close();
  }
}

test('desktop excludes dangerous English and Cyrillic labels before advice', async t => {
  const words = [
    'delete', 'remove', 'erase', 'trash', 'discard', 'reset', 'send', 'submit',
    'publish', 'buy', 'pay', 'purchase', 'close', 'quit', 'exit', 'password',
    'permission', 'download', 'install', 'uninstall',
    'удалить', 'стереть', 'сбросить', 'отправить', 'опубликовать', 'купить',
    'оплатить', 'закрыть', 'выйти', 'пароль', 'разрешение', 'скачать', 'установить'
  ];
  for (const word of words) {
    await t.test(word, async () => {
      for (const label of [word, word.toUpperCase(), `(${word})`, `Action: ${word}!`]) {
        const { result, payloads } = await observeDesktop(`button Description: ${label}, ID: public-button`);
        assert.deepEqual(result.refs, [], label);
        assert.deepEqual(payloads, [], label);
      }
    });
  }
});

test('desktop still permits ordinary labels and excludes disabled controls', async () => {
  for (const label of ['Open', 'Открыть', 'Repayment schedule', 'Buyer information']) {
    const { result, payloads } = await observeDesktop(`button Description: ${label}, ID: public-button`);
    assert.deepEqual(result.refs, ['ax1']);
    assert.equal(payloads.length, 1);
  }
  const disabled = await observeDesktop('button disabled Description: Open, ID: public-button');
  assert.deepEqual(disabled.result.refs, []);
  assert.deepEqual(disabled.payloads, []);
});

test('desktop redacts every synthetic credential without stateful test behavior', async () => {
  const first = `sk-${'A'.repeat(24)}`;
  const second = `ghp_${'B'.repeat(24)}`;
  for (let repeat = 0; repeat < 2; repeat++) {
    const { payloads } = await observeDesktop(`button Description: Inspect ${first} ${second}, ID: public-button`);
    assert.equal(payloads.length, 1);
    assert.equal(payloads[0].includes(first), false);
    assert.equal(payloads[0].includes(second), false);
    assert.equal(payloads[0].split('[REDACTED]').length - 1, 2);
  }
});

test('desktop fallback labels exclude private Value and ID metadata', async () => {
  for (const line of [
    'text field (settable) Public field, Value: SYNTHETIC_PRIVATE_VALUE, ID: private-id',
    'text field (settable) Value: SYNTHETIC_PRIVATE_VALUE, ID: private-id',
    'text field (settable) ID: private-id',
    'text field (settable) Description: Public field, Value: SYNTHETIC_PRIVATE_VALUE, ID: private-id'
  ]) {
    const { payloads } = await observeDesktop(line, 'set_value');
    for (const payload of payloads) {
      assert.equal(payload.includes('SYNTHETIC_PRIVATE_VALUE'), false, line);
      assert.equal(payload.includes('private-id'), false, line);
    }
  }
});

async function unusedPort() {
  const server = createServer();
  await new Promise((resolveListen, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolveListen);
  });
  const port = server.address().port;
  await new Promise((resolveClose, reject) => server.close(error => error ? reject(error) : resolveClose()));
  return port;
}

test('HTTP bridge supports escaped strings while preserving strict request admission', async t => {
  const token = 'synthetic_local_bridge_token';
  const calls = [];
  const engine = {
    async observe() { throw new Error('Unexpected observation'); },
    async act(request) { calls.push(request); return { acted: true, code: 'UI_ACTED' }; },
    async close() {}
  };
  const bridge = await startUiBridge({
    token, port: await unusedPort(),
    surfaces: [{ kind: 'browser', host: 'h', surface: 's', engine }],
    expires_at: Math.floor(Date.now() / 1000) + 60
  });
  const request = value => ({ action: 'set_value', kind: 'browser', host: 'h',
    surface: 's', revision: 1, ref: 'r1', value });
  async function post(body, accepted) {
    const before = calls.length;
    const response = await fetch(`http://127.0.0.1:${bridge.port}/sky-ui`, {
      method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' }, body
    });
    const result = await response.json();
    assert.equal(response.status, accepted ? 200 : 403, body);
    assert.equal(calls.length - before, accepted ? 1 : 0, body);
    assert.equal(result.acted, accepted, body);
    return calls.at(-1);
  }
  try {
    for (const value of ['Hello', 'Привет', 'Say "hello"', 'C:\\folder', '"revision": 9', 'Emoji: 😀']) {
      await t.test(`value ${value}`, async () => {
        assert.equal((await post(JSON.stringify(request(value)), true)).value, value);
      });
    }
    await t.test('escaped semantic keys and escaped Unicode values', async () => {
      const body = JSON.stringify(request('Привет'))
        .replace('"action"', '"\\u0061ction"')
        .replace('"revision"', '"revi\\u0073ion"')
        .replace('Привет', '\\u041f\\u0440\\u0438\\u0432\\u0435\\u0442');
      assert.equal((await post(body, true)).value, 'Привет');
    });
    const valid = JSON.stringify(request('Hello'));
    const invalid = [
      valid.replace('"action":', '"action":"click","action":'),
      valid.replace('"action":', '"\\u0061ction":"click","action":'),
      valid.replace('"revision":1', '"revision":1,"revi\\u0073ion":2'),
      valid.replace('"revision":1', '"revision":1e0'),
      valid.replace('"revision":1', '"revision":1.0'),
      valid.replace('"revision":1', '"revision":"1"'),
      valid.replace('"value":"Hello"', '"value":{"action":"set_value"}'),
      valid.replace('"value":"Hello"', '"value":["Hello"]'),
      valid.replace('"value":"Hello"', '"value":"\\q"'),
      valid.replace('"value":"Hello"', '"value":"unterminated'),
      valid.replace('"host":"h"', '"host":"other"'),
      valid.replace('"value":"Hello"', '"value":""'),
      valid.replace('"value":"Hello"', '"value":"Hello","extra":1'),
      valid.replace('"action":"set_value"', '"action":"run"'),
      valid.replace('"value":"Hello"', `"value":"${token}"`),
      `${valid} trailing`, '{}', '[]', 'null', '{', valid.slice(0, -1) + ',}'
    ];
    for (const [index, body] of invalid.entries()) {
      await t.test(`denied request ${index + 1}`, () => post(body, false));
    }
  } finally {
    await bridge.close();
  }
});
