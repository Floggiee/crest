import { test } from "node:test";
import assert from "node:assert/strict";
import { linePreview } from "./preview.ts";

test("the idle line shows the chosen preview while the pointer is on it, on the top edge, unless a notice already opened it (#162)", () => {
  assert.equal(linePreview(true, false, "peek", "notch", "top"), "notch");
  assert.equal(linePreview(true, false, "peek", "capsule", "top"), "capsule");
  // As before: the line grows a little.
  assert.equal(linePreview(true, false, "peek", "line", "top"), null);
  // Only while peeking: closed it is the line, open the panel.
  assert.equal(linePreview(true, false, "closed", "notch", "top"), null);
  assert.equal(linePreview(true, false, "open", "notch", "top"), null);
  // An urgent notice has opened the line into the notch already.
  assert.equal(linePreview(true, true, "peek", "capsule", "top"), null);
  // Not the line (the notch or the capsule peek as they do), not on a bottom or side edge.
  assert.equal(linePreview(false, false, "peek", "notch", "top"), null);
  assert.equal(linePreview(true, false, "peek", "notch", "bottom"), null);
  assert.equal(linePreview(true, false, "peek", "notch", "left"), null);
});
