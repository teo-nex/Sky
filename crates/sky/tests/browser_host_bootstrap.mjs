// Sky by NEXCORE · Created by Teo · SPDX-License-Identifier: MPL-2.0
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import { configuration, externalSuite, skyBinary } from './fixtures/public_ui_host.mjs';

test('public ui-host rejects invalid bootstrap configurations before readiness', () => {
  const valid = configuration(14127, 14128);
  for (const change of [{ expires_at: 1 }, { backend_token: valid.token }, { bindings: [] }]) {
    const config = { ...valid, ...change };
    const run = spawnSync(skyBinary(), ['ui-host'], {
      input: JSON.stringify(config) + '\n', encoding: 'utf8', timeout: 5000
    });
    if (run.error) throw run.error;
    assert.equal(run.status, 2);
    assert.equal(run.stdout, '');
    assert.equal(run.stderr.trim(), 'UI_HOST_CONFIG');
  }
});

await externalSuite('browser_host_bootstrap');
