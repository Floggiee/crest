import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { INTERVALS, addGpuLines, historySteps, normalizeInterval, normalizeRowInterval } from "./interval.ts";

test("the Hardware tool reads every half second up to every 5 seconds, once a second unless one of those is saved (#180)", () => {
  assert.deepEqual([...INTERVALS], [0.5, 1, 2, 3, 5]);
  for (const s of INTERVALS) assert.equal(normalizeInterval(s), s);
  for (const bad of [undefined, null, 0, 4, 1.5, 0.2, "2", -1, Number.NaN]) assert.equal(normalizeInterval(bad), 1);
});

test("the closed notch reads at its own rhythm unless an interval is chosen for it (#180)", () => {
  assert.equal(normalizeRowInterval(undefined), "auto");
  assert.equal(normalizeRowInterval("auto"), "auto");
  for (const s of INTERVALS) assert.equal(normalizeRowInterval(s), s);
  for (const bad of [4, "1", null, 0]) assert.equal(normalizeRowInterval(bad), "auto");
});

test("the history gains one value a second, whether the reads come every half second, every second with jitter, or after a pause", () => {
  const run = (pollMs: number, gaps: number[]) => {
    let owed = 0;
    return gaps.map((g) => {
      const r = historySteps(owed, g, pollMs);
      owed = r.owed;
      return r.steps;
    });
  };
  assert.deepEqual(run(500, [500, 500, 500, 500, 490, 510]), [1, 0, 1, 0, 0, 1]);
  assert.deepEqual(run(1000, [990, 1010, 1000, 1004, 996]), [1, 1, 1, 1, 1]);
  assert.deepEqual(run(3000, [3000, 12000, 3000]), [3, 3, 3]);
  assert.deepEqual(run(1000, [7000, 1000]), [1, 1]);
});

test("the Hardware header holds the interval and the ports button in one group, so neither lies over the other", () => {
  // Each HeaderActions is a layer of its own in the header's one grid cell: two of them in one tool overlap, and the top one takes
  // the clicks (the interval under the ports button, 1.4.1).
  const read = (f: string) => readFileSync(new URL(f, import.meta.url), "utf8");
  for (const view of ["./SystemView.tsx", "./MaterialSystem.tsx"]) assert.ok(!read(view).includes("<HeaderActions"), view);
  const ports = read("../ports/PortsPanel.tsx");
  assert.equal(ports.split("<HeaderActions").length - 1, 1);
  assert.match(read("./SystemView.tsx"), /<PortsEntry before=\{<IntervalSwitch \/>\} \/>/);
  assert.match(read("./MaterialSystem.tsx"), /<PortsEntry before=\{<IntervalSwitch \/>\} \/>/);
});

test("every GPU keeps its own minute: a read adds its load, one not read leaves a gap, and a line of gaps goes (#194)", () => {
  const two = [{ key: "a", usage: 10 }, { key: "b", usage: 40 }];
  let lines = addGpuLines({}, two, 1, 60);
  assert.deepEqual(lines, { a: [10], b: [40] });
  // A slow read fills the seconds between linearly, as the picked GPU's line does.
  lines = addGpuLines(lines, [{ key: "a", usage: 40 }, { key: "b", usage: null }], 3, 60);
  assert.deepEqual(lines.a, [10, 20, 30, 40]);
  assert.ok(lines.b.slice(1).every(Number.isNaN), "no load read: gaps");
  // Not read at all on this rhythm: every line gaps, none is lost.
  lines = addGpuLines(lines, [], 1, 60);
  assert.deepEqual(Object.keys(lines), ["a", "b"]);
  assert.ok(Number.isNaN(lines.a.at(-1)!));
  assert.equal(addGpuLines(lines, two, 0, 60), lines, "a read that adds no second changes nothing");
  // A minute long at most; an adapter gone for a whole minute is dropped.
  lines = addGpuLines(lines, [{ key: "a", usage: 5 }], 60, 60);
  assert.equal(lines.a.length, 60);
  assert.deepEqual(Object.keys(lines), ["a"]);
});
