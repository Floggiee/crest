import { test } from "node:test";
import assert from "node:assert/strict";
import { playbackTime } from "./playback.ts";

test("a song under an hour reads m:ss, one of an hour or more h:mm:ss on both sides (#192)", () => {
  assert.equal(playbackTime(0, 200), "0:00");
  assert.equal(playbackTime(75.9, 200), "1:15");
  assert.equal(playbackTime(3599, 3599), "59:59");
  // An hour long: every time of it with hours, so the two sides read alike.
  assert.equal(playbackTime(75, 5400), "0:01:15");
  assert.equal(playbackTime(5400, 5400), "1:30:00");
  assert.equal(playbackTime(36000 + 61, 40000), "10:01:01");
  // A position past the end or below zero, as a stream can report, is clamped.
  assert.equal(playbackTime(-3, 200), "0:00");
});
