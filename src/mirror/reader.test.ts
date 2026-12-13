import { test } from "node:test";
import assert from "node:assert/strict";
import { mirrorReader } from "./reader.ts";

test("a resumed notch fills missing values from its seed without rewinding live updates", () => {
  const values: Record<string, unknown> = {};
  const receive = mirrorReader((key, value) => { values[key] = value; });
  receive({ revision: 14, values: { track: "new" } });
  receive({ revision: 13, values: { track: "old", row: "clock", artwork: "cover" } });
  receive({ revision: 16, values: { artwork: null } });
  receive({ revision: 15, values: { row: "clock and timer", artwork: "previous" } });
  assert.deepEqual(values, { track: "new", row: "clock and timer", artwork: null });
});
