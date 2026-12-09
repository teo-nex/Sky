// Sky by NEXCORE · Created by Teo · SPDX-License-Identifier: MPL-2.0
import assert from 'node:assert/strict';
import test from 'node:test';
import { binding, externalSuite, launchHost } from './fixtures/public_ui_host.mjs';

test('public ui-host authenticates a local browser action and closes on operator stop', async t => {
  const host = await launchHost(t);
  const action = { ...binding, action: 'click', revision: 1, ref: 'ref1' };
  const denied = await host.post(action, 'unregistered_fixture_token');
  assert.equal(denied.status, 403);
  assert.equal((await denied.json()).acted, false);
  assert.deepEqual(host.calls, []);

  const result = await host.post(action);
  assert.equal(result.status, 200);
  assert.deepEqual(await result.json(), { acted: true, code: 'UI_ACTED' });
  assert.deepEqual(host.calls, [{ authorization: 'Bearer ' + host.config.backend_token, path: '/sky-ui', body: action }]);
  await host.stop();
});

await externalSuite('browser_host_cli');
