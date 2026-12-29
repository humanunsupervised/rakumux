import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { schemas, validators } from "../test-support/validation.mjs";

const fixtures = JSON.parse(readFileSync(new URL("../fixtures/chats.json", import.meta.url), "utf8"));
const feed = JSON.parse(readFileSync(new URL("../fixtures/messages.json", import.meta.url), "utf8"));
const base = fixtures.chatUpload.valid[0].value;

/** The first valid chat upload with one change: to the envelope, its chat, the chat's session or its first message. */
function variant({ patch, chat, session, message }) {
  const upload = structuredClone(base);
  Object.assign(upload, patch);
  Object.assign(upload.chat, chat);
  Object.assign(upload.chat.session, session);
  if (message) Object.assign(upload.messages[0], message);
  for (const key of Object.keys(upload.chat)) if (upload.chat[key] === null) delete upload.chat[key];
  return upload;
}

test("valid chat uploads pass", () => {
  for (const { note, value } of fixtures.chatUpload.valid) {
    assert.equal(validators.chatUpload(value), true, note);
  }
});

test("invalid chat uploads fail", () => {
  for (const fixture of fixtures.chatUpload.invalid) {
    assert.equal(validators.chatUpload(variant(fixture)), false, fixture.note);
  }
});

test("part text is bounded in UTF-8 bytes, not characters", () => {
  for (const { note, text, count, valid } of fixtures.chatUpload.bounds) {
    const parts = [{ type: "text", text: text.repeat(count) }];
    assert.equal(validators.chatUpload(variant({ message: { role: "assistant", parts } })), valid, note);
    const output = [{ type: "tool_result", output: text.repeat(count) }];
    assert.equal(validators.chatUpload(variant({ message: { parts: output } })), valid, `${note} (output)`);
  }
});

test("a full prompt fits in one chat part without widening the limits on other output", () => {
  const valid = (role, text, type = "text") => validators.chatUpload(variant({ message: { role, parts: [{ type, text }] } }));
  const prompt = "😀".repeat(50_000);
  assert.equal(valid("user", prompt), true);
  assert.equal(valid("user", prompt + "a"), false);
  assert.equal(valid("user", prompt, "reasoning"), false);
  assert.equal(valid("assistant", prompt), false);
});

test("at most 100 messages of 64 parts are uploaded at once", () => {
  const messages = (count) => Array.from({ length: count }, () => structuredClone(base.messages[0]));
  assert.equal(validators.chatUpload(variant({ patch: { messages: messages(100) } })), true);
  assert.equal(validators.chatUpload(variant({ patch: { messages: messages(101) } })), false);
  const parts = (count) => Array.from({ length: count }, () => ({ type: "text", text: "a" }));
  assert.equal(validators.chatUpload(variant({ message: { parts: parts(64) } })), true);
  assert.equal(validators.chatUpload(variant({ message: { parts: parts(65) } })), false);
});

for (const kind of ["chatAccepted", "turn"]) {
  test(`${kind} messages validate`, () => {
    for (const value of fixtures[kind].valid) assert.equal(validators[kind](value), true, JSON.stringify(value));
    for (const value of fixtures[kind].invalid) assert.equal(validators[kind](value), false, JSON.stringify(value));
  });
}

test("a reply names its turn's last position, which older machines leave out", () => {
  const entry = structuredClone(feed.upload.valid[0].value);
  assert.equal(validators.upload(entry), true);
  entry.entries[0].position = 2400;
  assert.equal(validators.upload(entry), true);
  entry.entries[0].position = -1;
  assert.equal(validators.upload(entry), false);
});

test("a message's subagent is optional, its id and label bounded", () => {
  const marked = (subagent) => variant({ message: { subagent } });
  assert.equal(validators.chatUpload(variant({})), true, "older machines send none");
  assert.equal(validators.chatUpload(marked({ id: "a1b2c3d4e5f60718" })), true, "an id alone");
  assert.equal(validators.chatUpload(marked({ id: "a".repeat(64) })), true, "a 64-character id");
  assert.equal(validators.chatUpload(marked({ id: "a1", call_id: "call_9|fc_1" })), true, "OpenCode's call ids");
  assert.equal(validators.chatUpload(marked({ id: "a1", label: "é".repeat(120) })), true, "120 characters of label");
  assert.equal(validators.chatUpload(marked({ id: "a1", label: "é".repeat(121) })), false, "121 don't fit");
  assert.equal(validators.chatUpload(marked({ id: "a1", label: "😀".repeat(120) })), true, "120 four-byte characters");
  assert.equal(validators.chatUpload(marked({ id: "a1", label: "😀".repeat(121) })), false);
});

test("chat body caps are annotated for the transport", () => {
  assert.equal(schemas["chat-upload"]["x-maxBodyBytes"], 4194304);
  assert.equal(schemas.turn["x-maxBodyBytes"], 4194304);
});
