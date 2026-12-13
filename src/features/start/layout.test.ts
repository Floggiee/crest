import { test } from "node:test";
import assert from "node:assert/strict";
import { fitStartLayout, START_NOTCH_CHROME, startRoom } from "./layout.ts";

const overview = { w: 520, h: 230 }, launcher = { w: 520, h: 164 };
const pinned = { count: 30, iconSize: "medium", names: true, offer: true } as const;

test("Start fits six launcher columns at the usual width and uses the actual fitted width for rows", () => {
  const grid = { ...pinned, count: 11 };
  assert.deepEqual(fitStartLayout(overview, launcher, grid, { w: 800, h: 800 }, 1), {
    size: { w: 520, h: 574 }, columns: null, overviewHeight: 230, launcherHeight: 252, gridHeight: 172,
  });
  assert.deepEqual(fitStartLayout(overview, launcher, grid, { w: 496, h: 800 }, 1), {
    size: { w: 496, h: 662 }, columns: null, overviewHeight: 230, launcherHeight: 340, gridHeight: 260,
  });
});

test("Start grows the stacked menu for all four rows on 1080p and 960p desktops", () => {
  for (const screen of [{ w: 1920, h: 1080 }, { w: 1707, h: 960 }]) {
    const room = startRoom({
      width: screen.w, height: screen.h, workTop: 0, workHeight: screen.h - 48, workLeft: 0, workWidth: screen.w,
    }, "top", 0);
    assert.deepEqual(fitStartLayout(overview, { ...launcher, h: 480 }, pinned, room, 1), {
      size: { w: 520, h: 802 }, columns: null, overviewHeight: 230, launcherHeight: 480, gridHeight: 348,
    });
  }
});

test("Start fits inwards from each edge and leaves space for the notch chrome", () => {
  const monitor = { width: 1280, height: 720, workLeft: 48, workWidth: 1232, workTop: 0, workHeight: 680 };
  const room = { w: 1192, h: 660 - START_NOTCH_CHROME };
  assert.deepEqual(startRoom(monitor, "top", 0), room);
  assert.deepEqual(startRoom(monitor, "bottom", 680), room);
  assert.deepEqual(startRoom(monitor, "left", 48), room);
  assert.deepEqual(startRoom(monitor, "right", 1280), room);
  assert.deepEqual(startRoom(monitor, "left", 0), { ...room, w: 1240 });
});

test("Start moves Overview beside Launcher when stacking would cost rows at the current scale", () => {
  const large = { ...pinned, iconSize: "large" } as const;
  assert.deepEqual(fitStartLayout(overview, launcher, large, { w: 1691, h: 856 }, 1.25), {
    size: { w: 1052, h: 560 }, columns: { overview: 520, launcher: 520 }, overviewHeight: 230, launcherHeight: 476, gridHeight: 396,
  });
  const noNames = fitStartLayout(overview, launcher, { ...large, names: false, offer: false }, { w: 1691, h: 905 }, 1.25);
  assert.equal(noNames.columns, null);
  assert.equal(noNames.gridHeight, 324);
});

test("Start gives space back to Overview when only whole rows fit on a narrow display", () => {
  const four = fitStartLayout(overview, launcher, pinned, { w: 900, h: 740 }, 1.25);
  assert.equal(four.columns, null);
  assert.equal(four.gridHeight, 348);
  assert.equal(four.overviewHeight, 72);
  const three = fitStartLayout(overview, launcher, pinned, { w: 650, h: 650 }, 1.25);
  assert.equal(three.gridHeight, 260);
  assert.equal(three.launcherHeight, 340);
  assert.equal(three.overviewHeight, 88);
  assert.equal(three.size.h, 520);
});

test("Start keeps the picker in the same column and does not apply the grid cap to it", () => {
  const room = { w: 1320, h: 650 };
  const grid = fitStartLayout(overview, launcher, pinned, room, 1);
  const picker = fitStartLayout(overview, launcher, pinned, room, 1, 374);
  assert.deepEqual(picker.columns, grid.columns);
  assert.equal(picker.launcherHeight, 374);
  assert.equal(picker.gridHeight, undefined);
  assert.deepEqual(fitStartLayout(overview, launcher, null, { w: 800, h: 800 }, 1), {
    size: { w: 520, h: 486 }, columns: null, overviewHeight: 230, launcherHeight: 164, gridHeight: undefined,
  });
});
