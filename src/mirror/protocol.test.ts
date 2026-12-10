import { test } from "node:test";
import assert from "node:assert/strict";
import { changedSample, type MotionStyles } from "./protocol.ts";

test("the motion stream only sends new values, including clearing a finished effect", () => {
  const empty: MotionStyles = ["", "", "", ""];
  const playing: MotionStyles = ["scaleY(.5)", "", "", ""];
  assert.equal(changedSample(undefined, empty), false);
  assert.equal(changedSample(undefined, playing), true);
  assert.equal(changedSample(playing, [...playing]), false);
  assert.equal(changedSample(playing, empty), true);
  assert.equal(changedSample(playing, [playing[0], "0.5", "", ""]), true);
});
