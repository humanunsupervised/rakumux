import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { validators } from "../test-support/validation.mjs";

const fixtures = JSON.parse(readFileSync(new URL("../fixtures/screens.json", import.meta.url), "utf8"));

const check = (name, validate) => {
  for (const value of fixtures[name].valid) assert.equal(validate(value), true, JSON.stringify(value));
  for (const { note, value } of fixtures[name].invalid) assert.equal(validate(value), false, note);
};

test("a machine's hello names what it does beyond pokes", () => check("hello", validators.realtimeHello));
test("screen_wanted names the watched sessions, the whole set each time", () => check("wanted", validators.screenWanted));
test("a screen frame is text rows, masked plain text, whole or the rows that changed", () => check("screen", validators.screen));
test("screen_end says why a watched session sends no more", () => check("end", validators.screenEnd));
