import { test } from "node:test";
import assert from "node:assert/strict";
import { rideGap, RIDE_START, type Ride } from "./ride.ts";

/** Runs the shape's heights through `rideGap` for one target, the gaps it gives. */
function ride(from: Ride, target: number, heights: number[]): { gaps: number[]; last: Ride } {
  let r = from;
  const gaps = heights.map((h) => {
    const next = rideGap(h, target, r);
    r = next.ride;
    return next.gap;
  });
  return { gaps, last: r };
}

test("the bottom tool bar rides the shape's edge only once the panel has opened (#155)", () => {
  // Opening: the shape still grows from the closed notch, the bar keeps its place until the shape first reaches the panel.
  const open = ride(RIDE_START, 320, [80, 200, 319.6]);
  assert.deepEqual(open.gaps, [0, 0, 0]);
  assert.equal(open.last.settled, true);
  // A taller tool: the shape springs from 320 to 440 and the bar stays on its bottom edge, above where it will land.
  assert.deepEqual(ride(open.last, 440, [350]).gaps, [-90]);
});

test("the bar stays put while the spring overshoots, past where it lands (#172)", () => {
  // Opening ends in the spring's overshoot: 322 then back to 320. The bar no longer bobs down with it.
  const open = ride(RIDE_START, 320, [100, 320, 322, 321, 320]);
  assert.deepEqual(open.gaps, [0, 0, 0, 0, 0]);
  // Growing to a taller tool: it rides up with the edge, then holds through the overshoot past 440.
  const taller = ride(open.last, 440, [330, 400, 438, 443, 440]);
  assert.deepEqual(taller.gaps, [-110, -40, -2, 0, 0]);
  // Shrinking to a shorter tool: it rides down with the edge, then holds through the undershoot below 320.
  const shorter = ride(taller.last, 320, [430, 360, 322, 317, 320]);
  assert.deepEqual(shorter.gaps, [110, 40, 2, 0, 0]);
});
