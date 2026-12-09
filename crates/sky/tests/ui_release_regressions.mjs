// Sky by NEXCORE · Created by Teo · SPDX-License-Identifier: MPL-2.0
import assert from 'node:assert/strict';
import test from 'node:test';
import { binding, externalSuite, launchHost } from './fixtures/public_ui_host.mjs';

test('public relay preserves Unicode field values and enforces the registered surface', async t => {
  const host = await launchHost(t);
  const change = { ...binding, action: 'set_value', revision: 2, ref: 'ref2', value: 'Счёт "А" \\ OK' };
  const result = await host.post(change);
  assert.equal(result.status, 200);
  assert.deepEqual(await result.json(), { acted: true, code: 'UI_ACTED' });
  assert.deepEqual(host.calls[0].body, change);
  const outside = await host.post({ ...change, surface: 'other' });
  assert.equal(outside.status, 403);
  assert.equal((await outside.json()).acted, false);
  assert.equal(host.calls.length, 1);
  await host.stop();
});

await externalSuite('ui_release_regressions');
