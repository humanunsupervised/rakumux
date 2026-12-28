import assert from "node:assert/strict";
import { test } from "node:test";
import { validators } from "../test-support/validation.mjs";

const b64 = (bytes) => Buffer.from(bytes).toString("base64url");
const command = b64(JSON.stringify({ v: 1, kind: "delete_session", machine: "01K89ZQ4D2F6H8J0K2M4N6P8R1", id: "01K8A2B3C4D5E6F7G8H9J0K1M2", at: 1761220000000, expires: 1761220600000, session: "01K89ZQ4D2F6H8J0K2M4N6P8R0" }));
const passkey = { device: b64([1, 2, 3, 4]), command, signature: b64(new Uint8Array(70)), authenticator_data: b64(new Uint8Array(37)), client_data: b64("{}") };
const phone = { device: b64([5, 6]), command, signature: b64(new Uint8Array(71)) };
const deletion = { id: "01K8A2B3C4D5E6F7G8H9J0K1M2", machine: "studio", session: "01K89ZQ4D2F6H8J0K2M4N6P8R0", status: "pending", created_at: 1761220000000, status_at: 1761220000000 };
const point = b64(Uint8Array.from({ length: 65 }, (_, i) => (i === 0 ? 4 : i)));
const device = { key_id: b64([1, 2, 3, 4]), format: "webauthn", public_key: point, name: "MacBook" };
const proposal = { id: "01K8A2B3C4D5E6F7G8H9J0K1M3", pairing: "K7QM", device, tag: b64(new Uint8Array(32)) };

test("requests carry the command a paired device signed", () => {
  assert.equal(validators.sessionDeletion({ version: 1, session_deletion: { ...deletion, signed: passkey } }), true);
  assert.equal(validators.sessionDeletion({ version: 1, session_deletion: { ...deletion, signed: phone } }), true);
  const { client_data, ...half } = passkey;
  assert.equal(validators.sessionDeletion({ version: 1, session_deletion: { ...deletion, signed: half } }), false, "a passkey's data goes together");
  assert.equal(validators.sessionDeletion({ version: 1, session_deletion: { ...deletion, signed: { ...phone, signature: "not base64!" } } }), false);
});

test("a signed Exited selection contains distinct session ids within one machine's list limit", () => {
  const valid = (exited) => validators.sessionDeletion({ version: 1, session_deletion: { ...deletion, signed: phone, exited } });
  assert.equal(valid([deletion.session]), true);
  for (const ids of [[], ["bad"], [deletion.session, deletion.session],
    Array.from({ length: 201 }, (_, i) => String(i).padStart(26, "0"))]) assert.equal(valid(ids), false);
});

test("both directions of a pin require a signed request separate from a workspace move", () => {
  const valid = (fields) => validators.sessionMove({ version: 1, session_move: { ...deletion, ...fields } });
  for (const pinned of [false, true]) {
    const signed = { ...phone, command: b64(JSON.stringify({ kind: "pin_session", session: deletion.session, pinned })) };
    assert.equal(valid({ pinned, signed }), true);
    assert.equal(valid({ pinned }), false);
    assert.equal(valid({ pinned, signed, workspace: "Launch" }), false);
    assert.equal(valid({ pinned: String(pinned), signed }), false);
  }
});

test("a machine refuses a command for its signature", () => {
  for (const failure of ["unsigned", "unknown_device", "bad_signature", "expired"]) {
    assert.equal(validators.sessionDeletionStatus({ version: 1, id: deletion.id, machine: "studio", status: "failed", failure }), true, failure);
    assert.equal(validators.replyStatus({ version: 1, id: deletion.id, machine: "studio", status: "failed", failure }), true, failure);
  }
});

test("replies written on a machine may be signed", () => {
  assert.equal(validators.replyUpload({ version: 1, id: deletion.id, entry: deletion.session, text: "go on", from: "studio", signed: phone }), true);
});

test("a session list names its paired devices and its id", () => {
  const list = { version: 1, machine: "studio", sessions: [], at: 1761220000000, capabilities: ["signed_commands"], paired_devices: [{ key_id: device.key_id, format: "p256", name: "iPhone" }], machine_id: "01K89ZQ4D2F6H8J0K2M4N6P8R1" };
  assert.equal(validators.sessionsUpload(list), true);
  assert.equal(validators.sessionsUpload({ ...list, paired_devices: [{ ...device }] }), false, "never a public key");
});

test("only a phone may advertise a private terminal address, without credentials or a path", () => {
  const phone = { key_id: device.key_id, name: "Phone", format: "p256", terminal_address: "studio.tail123.ts.net:7338" };
  const list = (paired) => ({ version: 1, at: 1761220000000, machine: "studio", capabilities: ["signed_commands"], sessions: [], paired_devices: [paired] });
  assert.equal(validators.sessionsUpload(list(phone)), true);
  assert.equal(validators.sessionsUpload(list({ ...phone, format: "webauthn" })), false);
  for (const terminal_address of ["public.example:7338", "a.b.ts.net:0", "secret@studio.tail123.ts.net:7338", "studio.tail123.ts.net:7338/path"]) {
    assert.equal(validators.sessionsUpload(list({ ...phone, terminal_address })), false, terminal_address);
  }
});

test("a pairing goes by the code's first group only", () => {
  assert.equal(validators.pairingOpen({ version: 1, machine: "studio", pairing: "K7QM", expires_at: 1761220300000 }), true);
  assert.equal(validators.pairingOpen({ version: 1, machine: "studio", pairing: "K7QM4XPA", expires_at: 1761220300000 }), false);
  assert.equal(validators.pairingOpen({ version: 1, machine: "studio", pairing: "K7QO", expires_at: 1761220300000 }), false);
  assert.equal(validators.pairing({ version: 1, pairing: "K7QM", expires_at: 1761220300000 }), true);
});

test("a device proposes its key with the code's tag", () => {
  assert.equal(validators.pairingPropose({ version: 1, device, tag: proposal.tag }), true);
  assert.equal(validators.pairingPropose({ version: 1, device: { ...device, name: "two\nlines" }, tag: proposal.tag }), false);
  assert.equal(validators.pairingPropose({ version: 1, device: { ...device, public_key: "AAAA" }, tag: proposal.tag }), false);
  assert.equal(validators.replies({ version: 1, replies: [], latest_seq: 0, more: false, pairings: [proposal] }), true);
  assert.equal(validators.replies({ version: 1, replies: [], latest_seq: 0, more: false, pairings: [proposal, proposal] }), false);
});

test("a machine reports a proposal paired or why not", () => {
  const status = { version: 1, machine: "studio", pairing: "K7QM", proposal: proposal.id };
  assert.equal(validators.pairingStatus({ ...status, status: "paired" }), true);
  assert.equal(validators.pairingStatus({ ...status, status: "failed", failure: "wrong_code" }), true);
  assert.equal(validators.pairingStatus({ ...status, status: "failed" }), false);
  assert.equal(validators.pairingProposal({ version: 1, id: proposal.id, pairing: "K7QM", machine: "studio", status: "pending" }), true);
  assert.equal(validators.pairingProposal({ version: 1, id: proposal.id, pairing: "K7QM", machine: "studio", status: "failed", failure: "refused" }), true);
});

test("pairing errors are static", () => {
  assert.equal(validators.error({ error: { code: "pairing_taken", message: "Another pairing uses this code." } }), true);
  assert.equal(validators.error({ error: { code: "pairing_closed", message: "No pairing waits for this code." } }), true);
});

test("a machine that takes only signed commands says so, and pause is signed", () => {
  const list = { version: 1, machine: "studio", sessions: [], at: 1761220000000, capabilities: ["signed_commands", "signed_only"], paired_devices: [], machine_id: "01K89ZQ4D2F6H8J0K2M4N6P8R1" };
  assert.equal(validators.sessionsUpload(list), true);
  const pause = { id: deletion.id, machine: "studio", heartbeat: deletion.session, action: "pause", status: "pending", created_at: 1761220000000, status_at: 1761220000000 };
  assert.equal(validators.heartbeatAction({ version: 1, heartbeat_action: { ...pause, signed: phone } }), true);
  assert.equal(validators.heartbeatAction({ version: 1, heartbeat_action: { ...pause, signed: { ...phone, signature: "not base64!" } } }), false);
  for (const failure of ["unsigned", "unknown_device", "bad_signature", "expired"]) {
    assert.equal(validators.heartbeatActionStatus({ version: 1, id: deletion.id, machine: "studio", status: "failed", failure }), true, failure);
  }
});

test("a model selection binds an agent and conversation, separate from pins and workspaces", () => {
  const model = { agent: "codex", name: "gpt-5", conversation_id: null };
  const signed = { ...phone, command: b64(JSON.stringify({ kind: "set_session_model", session: deletion.session, model })) };
  const valid = (extra) => validators.sessionMove({ version: 1, session_move: { ...deletion, ...extra } });
  assert.equal(valid({ model, signed }), true);
  assert.equal(valid({ model }), false);
  assert.equal(valid({ model, signed, pinned: false }), false);
  assert.equal(valid({ model, signed, workspace: "Launch" }), false);
  for (const bad of [{ name: "a\nls" }, { name: "-h" }, { name: "b c" }, { agent: "shell" },
    { agent: "claude-code", name: "invalid" }, { conversation_id: "" }, { command: "/model" }]) {
    assert.equal(valid({ model: { ...model, ...bad }, signed }), false);
  }
  const session = { id: deletion.session, name: "Demo", agent: "codex", lifecycle: "idle",
    status: "live", pinned: false, last_active_at: deletion.created_at };
  const upload = (models) => validators.sessionsUpload({ version: 1, machine: "studio", at: deletion.created_at,
    capabilities: ["session_models"], sessions: [{ ...session, models }] });
  assert.equal(upload({ options: ["gpt-5"], current: "gpt-5" }), true);
  assert.equal(upload({ options: ["gpt-5", "gpt-5"] }), false);
  assert.equal(upload({ options: ["/bad"] }), false);
  const effort = { agent: "codex", conversation_id: "chat", reasoning: "high" };
  assert.equal(valid({ model: effort, signed }), true);
  assert.equal(valid({ model: { ...effort, name: "gpt-5" }, signed }), true);
  for (const next of [{ reasoning: "high\n" }, { reasoning: "default" }, { reasoning: undefined },
    { agent: "claude-code", reasoning: "ultra" }, { agent: "opencode", reasoning: "persistent" }]) {
    assert.equal(valid({ model: { ...effort, ...next }, signed }), false);
  }
  const supports = (options) => upload({ options: ["gpt-5"], reasoning: { options, current: "low" } });
  assert.equal(supports(["low", "high"]), true);
  assert.equal(supports(["low", "low"]), false);
  assert.equal(supports(["low", "bad"]), false);
  const perModel = (by_model) => upload({ options: ["gpt-5"], reasoning: { options: ["low"], by_model } });
  assert.equal(perModel({ "gpt-5": ["low", "xhigh"] }), true);
  assert.equal(perModel({ "gpt-5": ["unknown"] }), false);
  assert.equal(perModel({ "/bad": ["high"] }), false);
});
