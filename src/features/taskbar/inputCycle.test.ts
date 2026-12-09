import { test } from "node:test";
import assert from "node:assert/strict";
import { nextInput } from "./widgets.ts";

test("the input picker wraps both ways and stays within the language for a layout-only shortcut", () => {
  const [us, german, uk, japanese] = ["00000409", "00000407", "00000809", "0411:TIP:profile"];
  const choices = [us, german, uk, japanese].map((id) => ({ id, name: id, language: "" }));
  assert.equal(nextInput(choices, japanese, 1), us);
  assert.equal(nextInput(choices, us, -1), japanese);
  assert.equal(nextInput(choices, us, 2), uk);
  assert.equal(nextInput(choices, uk, 2), us);
  assert.equal(nextInput(choices, japanese, 2), japanese);
  assert.equal(nextInput([], us, 1), us);
});
