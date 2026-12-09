# UI adapter tests

From the repository root, run `node --test crates/sky/tests/*.mjs` with Node.js 20+ and the repository's Rust toolchain. The runner builds the public `sky` binary through Cargo and tests `sky ui-host` against a synthetic loopback backend. Set `SKY_UI_TEST_BINARY` to an existing `sky` binary to test a specific build.

The v177 snapshot also supplied the three JavaScript adapter suites in this directory. To run them alongside the public tests, set `SKY_UI_TEST_ROOT` to a trusted adapter checkout containing these entry points and their dependencies.

- `integrations/browser/browser-host.mjs`
- `integrations/browser/ui-host.mjs`
- `integrations/desktop/computer-surface.mjs`

With this variable unset the runner reports one skipped integration per external suite. With it set, missing modules and failing adapter assertions fail the run.
