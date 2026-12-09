import { createHash } from "node:crypto";
import { readFileSync, statSync } from "node:fs";

const reference = "Follow the developer instructions in the conversation.";
const defaultDigest = "217fe440e6172dc877988e0513a5b59a37b5f178e2aa286b3fc03e2bb827825b";
const digest = value => createHash("sha256").update(value).digest("hex");

function readGatewayDefault(path) {
  const stat = statSync(path);
  if (!stat.isFile() || stat.size > 128 * 1024) throw Error("Expected an OmniRoute instructions file");
  const source = readFileSync(path, "utf8");
  if (digest(source) === defaultDigest) return source;
  // Read the installed TypeScript literal as data. Accept only the verified text.
  const literal = /^export const CODEX_DEFAULT_INSTRUCTIONS = `((?:\\[\s\S]|[^`\\])*)`;[ \t]*$/m.exec(source);
  const text = literal?.[1].replace(/\r\n?/g, "\n").replace(/\\([`\\])/g, "$1");
  if (text === undefined || digest(text) !== defaultDigest) throw Error("Unrecognized OmniRoute default instructions");
  return text;
}

export function instructionLayout(setting, model) {
  if (model !== "codex/gpt-6.2-sol" && model !== "gpt-6.2-sol") throw Error("Instruction layout requires the configured GPT-6.2 Sol route");
  const fallback = setting === "client" ? undefined : readGatewayDefault(setting);
  return body => {
    if (body.model !== model || !Array.isArray(body.input) || body.conversation || body.previous_response_id ||
        body.store === true || body.background || body.input.some(item => item?.type === "item_reference")) return body;
    let end = 0;
    while (["system", "developer"].includes(body.input[end]?.role)) end++;
    if (body.input[end]?.role !== "user" || (body.instructions != null && typeof body.instructions !== "string")) return body;
    const text = body.instructions?.trim() ? body.instructions : fallback;
    if (!text || text === reference) return body;
    const message = { type: "message", role: "developer", content: [{ type: "input_text", text }] };
    return { ...body, instructions: reference, input: [...body.input.slice(0, end), message, ...body.input.slice(end)] };
  };
}
