import { Buffer } from "node:buffer";
import { readFileSync } from "node:fs";
import Ajv2020 from "ajv/dist/2020.js";

/** Canonical schema documents, loaded locally without resolving network references. */
export const schemas = Object.freeze(
  Object.fromEntries(
    ["common", "upload", "accepted", "page", "error", "chat-upload", "chat-accepted", "turn", "reply-upload", "reply-status", "reply", "replies", "sessions-upload", "sessions-stored", "realtime", "poke", "machine-enrol", "machine-credential", "machine-credentials", "machine-token", "resources-upload", "resources-stored", "new-session-status", "new-session", "session-deletion-status", "session-deletion", "session-rename-status", "session-rename", "session-move-status", "session-move", "workspace-change-status", "workspace-change", "heartbeats-upload", "heartbeats-stored", "heartbeat-action-status", "heartbeat-action", "update-status", "machine-update", "logs-upload", "logs-stored", "pairing-open", "pairing", "pairing-propose", "pairing-proposal", "pairing-status", "realtime-hello", "screen-wanted", "screen", "screen-end"].map((name) => [
      name,
      JSON.parse(readFileSync(new URL(`../${name}.schema.json`, import.meta.url), "utf8")),
    ]),
  ),
);

const ajv = new Ajv2020({
  strict: true,
  allErrors: true,
  ownProperties: true,
  unicodeRegExp: true,
  coerceTypes: false,
  removeAdditional: false,
  useDefaults: false,
});

ajv.addKeyword({
  keyword: "maxUtf8Bytes",
  type: "string",
  schemaType: "number",
  metaSchema: { type: "integer", minimum: 0 },
  validate: (limit, value) => Buffer.byteLength(value, "utf8") <= limit,
  errors: false,
});

// The raw-body reader, not an object-level validator, enforces this annotation.
ajv.addKeyword({
  keyword: "x-maxBodyBytes",
  schemaType: "number",
  metaSchema: { type: "integer", minimum: 0 },
  valid: true,
});

ajv.addSchema(schemas.common);

/** Development-only, non-mutating schema validators; AJV is not a product runtime. */
export const validators = Object.freeze({
  upload: ajv.compile(schemas.upload),
  accepted: ajv.compile(schemas.accepted),
  page: ajv.compile(schemas.page),
  error: ajv.compile(schemas.error),
  chatUpload: ajv.compile(schemas["chat-upload"]),
  chatAccepted: ajv.compile(schemas["chat-accepted"]),
  turn: ajv.compile(schemas.turn),
  replyUpload: ajv.compile(schemas["reply-upload"]),
  replyStatus: ajv.compile(schemas["reply-status"]),
  reply: ajv.compile(schemas.reply),
  replies: ajv.compile(schemas.replies),
  sessionsUpload: ajv.compile(schemas["sessions-upload"]),
  sessionsStored: ajv.compile(schemas["sessions-stored"]),
  realtime: ajv.compile(schemas.realtime),
  poke: ajv.compile(schemas.poke),
  realtimeHello: ajv.compile(schemas["realtime-hello"]),
  screenWanted: ajv.compile(schemas["screen-wanted"]),
  screen: ajv.compile(schemas.screen),
  screenEnd: ajv.compile(schemas["screen-end"]),
  logsUpload: ajv.compile(schemas["logs-upload"]),
  logsStored: ajv.compile(schemas["logs-stored"]),
  resourcesUpload: ajv.compile(schemas["resources-upload"]),
  resourcesStored: ajv.compile(schemas["resources-stored"]),
  machineEnrol: ajv.compile(schemas["machine-enrol"]),
  machineCredential: ajv.compile(schemas["machine-credential"]),
  machineCredentials: ajv.compile(schemas["machine-credentials"]),
  machineToken: ajv.compile(schemas["machine-token"]),
  newSessionStatus: ajv.compile(schemas["new-session-status"]),
  newSession: ajv.compile(schemas["new-session"]),
  sessionDeletionStatus: ajv.compile(schemas["session-deletion-status"]),
  sessionDeletion: ajv.compile(schemas["session-deletion"]),
  sessionRenameStatus: ajv.compile(schemas["session-rename-status"]),
  sessionRename: ajv.compile(schemas["session-rename"]),
  sessionMoveStatus: ajv.compile(schemas["session-move-status"]),
  sessionMove: ajv.compile(schemas["session-move"]),
  workspaceChangeStatus: ajv.compile(schemas["workspace-change-status"]),
  workspaceChange: ajv.compile(schemas["workspace-change"]),
  heartbeatsUpload: ajv.compile(schemas["heartbeats-upload"]),
  heartbeatsStored: ajv.compile(schemas["heartbeats-stored"]),
  heartbeatActionStatus: ajv.compile(schemas["heartbeat-action-status"]),
  heartbeatAction: ajv.compile(schemas["heartbeat-action"]),
  updateStatus: ajv.compile(schemas["update-status"]),
  machineUpdate: ajv.compile(schemas["machine-update"]),
  pairingOpen: ajv.compile(schemas["pairing-open"]),
  pairing: ajv.compile(schemas.pairing),
  pairingPropose: ajv.compile(schemas["pairing-propose"]),
  pairingProposal: ajv.compile(schemas["pairing-proposal"]),
  pairingStatus: ajv.compile(schemas["pairing-status"]),
});
