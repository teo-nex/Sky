import assert from "node:assert/strict";
import { test } from "node:test";
import { instructionLayout } from "../sky-cache-instructions.mjs";

const model = "codex/gpt-6.2-sol";
const layout = instructionLayout("client", model);
const body = { model, instructions: " Exact\n\n", input: [
  { role: "developer", content: "Tools policy" }, { role: "user", content: "Question" }
] };

test("places the exact supplied instruction once after the trusted prefix", () => {
  const result = layout(body);
  assert.deepEqual(result.input.map(x => x.role), ["developer", "developer", "user"]);
  assert.deepEqual(result.input[1].content, [{ type: "input_text", text: body.instructions }]);
  assert.equal(result.input[0], body.input[0]);
  assert.equal(result.input[2], body.input[1]);
  assert.equal(layout(result), result);
  assert.equal(body.input.length, 2);
});

test("preserves externally managed histories, unknown shapes and empty client instructions", () => {
  for (const flags of [{ previous_response_id: "r" }, { conversation: "c" }, { store: true }, { background: true },
    { model: "other" }, { input: [{ type: "item_reference" }] }, { input: [{ role: "assistant", content: "x" }] },
    { input: [] }, { instructions: " " }, { instructions: null }, { instructions: {} }]) {
    const original = { ...body, ...flags };
    assert.equal(layout(original), original);
  }
  assert.throws(() => instructionLayout("client", "other"), /route/);
  assert.throws(() => instructionLayout(import.meta.filename ?? new URL(import.meta.url), model), /Unrecognized/);
});
