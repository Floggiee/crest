// The live glass's queue (live.ts) against a fake Rust whose commands answer only when a test says so; how the real one answers is in
// capture/glass_live.rs and sysevents.rs. Node cannot load what live.ts imports (Tauri, the settings, the store with React), so the
// hooks below hand it this file's fakes instead, give "./params" its ".ts" and turn import.meta.env.DEV off. Each test loads a new copy
// of live.ts, as a page just loaded.

import { test } from "node:test";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import type { GlassEdge, GlassZone } from "../../platform/native";
import { LIVE_SETTLE_MS, glassEdgeZone, textureMap, type LiveMeta } from "./params.ts";

const LIVE = new URL("./live.ts", import.meta.url).href;
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!context.parentURL?.startsWith(LIVE)) return nextResolve(specifier, context);
    if (specifier === "./params") return nextResolve("./params.ts", context);
    return { url: import.meta.url, shortCircuit: true };
  },
  load(url, context, nextLoad) {
    const loaded = nextLoad(url, context);
    if (!url.startsWith(LIVE)) return loaded;
    return { ...loaded, source: Buffer.from(loaded.source as Uint8Array).toString().replaceAll("import.meta.env.DEV", "false") };
  },
});

// ---------- What live.ts imports ----------

export function createStore<T>(state: T) {
  const listeners = new Set<() => void>();
  return {
    get: () => state,
    set(next: T) {
      state = next;
      listeners.forEach((l) => l());
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}
export const noWinApis = false, isNative = true;
export const viewZoom = () => 1;
export const settings = { get: () => page.settings.get(), subscribe: (l: () => void) => page.settings.subscribe(l) };
export const glassLive: typeof import("../../platform/native").glassLive = {
  supported: async () => ({ supported: true, reason: null }),
  exclude: (on) => command("exclude", on),
  start: (zone, fps, edge) => command("start", zone, fps, edge),
  stop: () => command("stop"),
};
export function onGlassLiveStop(handler: typeof page.stopped) {
  page.stopped = handler;
  return () => {};
}
export function onSessionState(handler: typeof page.session) {
  page.session = handler;
  return () => {};
}

// ---------- The fake Rust and the page ----------

interface Call { name: "exclude" | "start" | "stop"; arg?: unknown; fps?: unknown; edge?: GlassEdge; resolve(value?: unknown): void; reject(code: string): void }
interface Themes { glass: boolean; glassLive: boolean; glassFps?: number }
const page = {
  settings: createStore<{ themes: Themes }>({ themes: { glass: true, glassLive: true } }),
  /** The commands not answered yet, and every command sent. */
  calls: [] as Call[],
  log: [] as string[],
  /** glass://live and status://session as live.ts listens to them. */
  stopped: (_: { gen: number; reason: string }) => {},
  session: (_: { locked: boolean; remote: boolean; asleep: boolean }) => {},
};
function command<T>(name: Call["name"], arg?: unknown, fps?: unknown, edge?: GlassEdge): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    page.log.push(name === "exclude" ? `exclude ${arg}` : name);
    page.calls.push({ name, arg, fps, edge, resolve: resolve as Call["resolve"], reject });
  });
}

// A 760 x 532 window at 200 %, the closed notch's need in it and the zone that makes (params.test.ts).
Object.assign(globalThis, { window: globalThis, innerWidth: 760, innerHeight: 532, devicePixelRatio: 2 });
const NEED = { x: 510, y: 0, w: 500, h: 100 }, ZONE = { x: 462, y: 0, w: 596, h: 100 };
const UNLOCKED = { locked: false, remote: false, asleep: false };
const flush = async () => {
  for (let i = 0; i < 10; i++) await new Promise((done) => setImmediate(done));
};

let pages = 0;
/** A page just loaded with Glass and the switch as given: a new copy of live.ts, a glass layer that draws, Rust saying it can run. */
async function load(themes: Themes = { glass: true, glassLive: true }, wants?: () => boolean) {
  Object.assign(page, { settings: createStore({ themes }), calls: [], log: [] });
  Object.assign(globalThis, { innerWidth: 760, innerHeight: 532, devicePixelRatio: 2 });
  const live = (await import(`./live.ts?page=${++pages}`)) as typeof import("./live");
  const drawn: LiveMeta[] = [];
  const layer = { uploadLive: (meta: LiveMeta) => (drawn.push(meta), true), freeLive() {} };
  live.setLiveRenderer(layer);
  live.startGlassLive(wants);
  await flush();
  const take = (name: Call["name"]) => {
    const call = page.calls.shift();
    assert.equal(call?.name, name, `sent so far: ${page.log.join(", ")}`);
    return call!;
  };
  const answer = async (name: Call["name"], value?: unknown) => {
    take(name).resolve(value);
    await flush();
  };
  return {
    live, drawn, layer, answer,
    async refuse(name: Call["name"], code: string) {
      take(name).reject(code);
      await flush();
    },
    frame: (gen: number, seq: number, zone: GlassZone = ZONE, view: { w: number; h: number; anchor?: { edge: GlassEdge } } = { w: 1520, h: 1064 }) =>
      live.receiveLive({ kind: "glass-live", gen, seq, ...zone, ww: view.w, wh: view.h, edge: view.anchor?.edge }, new ArrayBuffer(zone.w * zone.h * 4)),
    resize: (height: number) => {
      Object.assign(globalThis, { innerHeight: height / devicePixelRatio });
      return { w: 1520, h: height };
    },
    /** Past the exclusion and the stop of the session a page before may have left. */
    async ready() {
      await answer("exclude");
      await answer("stop");
      assert.equal(page.calls.length, 0);
    },
    /** The closed notch's zone wanted and its session running as `gen`. */
    async run(gen: number) {
      live.wantLive(NEED);
      await answer("start", { gen, ...ZONE });
    },
  };
}
const last = () => page.calls.at(-1);

test("a window's own condition (the bar's switch) asks for the exclusion with the notch's glass off", async () => {
  await load({ glass: false, glassLive: false }, () => true);
  assert.deepEqual(page.log, ["exclude true"]);
});

test("the notch's condition asks for no exclusion with its glass off", async () => {
  await load({ glass: false, glassLive: false });
  assert.deepEqual(page.log, ["exclude false"]);
});

test("the open panel's tool bar under Liquid Glass + asks for the exclusion with the closed notch's switch off, and puts it back as it ends", async () => {
  const t = await load({ glass: true, glassLive: false });
  await t.answer("exclude");
  t.live.liveForDock(true);
  assert.equal(page.log.at(-1), "exclude true");
  await t.answer("exclude");
  t.live.wantLive(NEED);
  assert.deepEqual([last()?.name, last()?.arg], ["start", ZONE]);
  await t.answer("start", { gen: 3, ...ZONE });
  // The close, in the order Notch.tsx runs its effects: the exclusion goes back first, and Rust stops the session with it.
  t.live.liveForDock(false);
  t.live.wantLive(null);
  await t.answer("exclude");
  assert.deepEqual(page.log, ["exclude false", "exclude true", "start", "exclude false"]);
  assert.equal(page.calls.length, 0);
});

test("with Glass off the tool bar asks for no exclusion", async () => {
  const t = await load({ glass: false, glassLive: false });
  t.live.liveForDock(true);
  await t.answer("exclude");
  assert.deepEqual(page.log, ["exclude false"]);
});

test("at load: the exclusion first, then a stop for the session a page before may have left", async () => {
  const t = await load();
  assert.deepEqual(page.log, ["exclude true"]);
  await t.answer("exclude");
  assert.deepEqual(page.log, ["exclude true", "stop"]);
  await t.answer("stop");
  assert.equal(page.calls.length, 0);
});

test("at load with the switch off: the exclusion is put back, which stops any session, and nothing more", async () => {
  const t = await load({ glass: true, glassLive: false });
  await t.answer("exclude");
  t.live.wantLive(NEED);
  assert.deepEqual(page.log, ["exclude false"]);
});

test("a zone wanted starts a session for it, with its slack; the first frame is drawn before the start answers", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  assert.deepEqual(last()?.arg, ZONE);
  t.frame(3, 1);
  assert.equal(t.live.liveFrame.get(), true);
  await t.answer("start", { gen: 3, ...ZONE });
  t.frame(3, 2);
  assert.equal(t.drawn.length, 2);
  assert.equal(page.calls.length, 0);
  // The peek: a stop, and the last copy stays.
  t.live.wantLive(null);
  assert.equal(last()?.name, "stop");
  assert.equal(t.live.liveFrame.get(), true);
});

test("a restart asked for during a start, then a peek: the session just started is stopped", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await flush();
  t.live.restartLive();
  t.live.wantLive(null);
  await t.answer("start", { gen: 3, ...ZONE });
  assert.equal(last()?.name, "stop");
});

test("a restart asked for during a start: a new session once it has answered", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await flush();
  t.live.restartLive();
  await t.answer("start", { gen: 3, ...ZONE });
  assert.deepEqual(last(), { ...last(), name: "start", arg: ZONE });
});

test("a restart asked for in the turn that sent a start (one commit that changes the zone and moves the window): that start is the one", async () => {
  const t = await load();
  await t.ready();
  // A drag's release: no zone before.
  t.live.wantLive(NEED);
  t.live.restartLive();
  await t.answer("start", { gen: 3, ...ZONE });
  assert.equal(page.calls.length, 0);
  // A session running, and a zone it has outgrown.
  t.live.wantLive({ x: 410, y: 0, w: 700, h: 132 });
  t.live.restartLive();
  await t.answer("start", { gen: 5, x: 362, y: 0, w: 796, h: 132 });
  assert.equal(page.calls.length, 0);
  assert.equal(page.log.filter((name) => name === "start").length, 2);
});

test("a restart asked for during a start that is refused: a new start all the same", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await flush();
  t.live.restartLive();
  await t.refuse("start", "transparency-off");
  assert.equal(last()?.name, "start");
});

test("closing Start replaces a bottom taskbar capture whose old zone is outside the smaller window", async () => {
  const t = await load();
  await t.ready();
  const expanded = t.resize(1048);
  const openZone = { x: 0, y: 984, w: 1520, h: 64 };
  t.live.wantLive(openZone, expanded);
  await t.answer("start", { gen: 3, ...openZone });
  t.frame(3, 1, openZone, expanded);
  assert.equal(t.live.liveFrame.get(), true);

  // The native move can reach the page before WebView2 has measured the shorter viewport.
  t.live.restartLive();
  assert.deepEqual(last()?.arg, openZone);
  const compact = t.resize(632);
  const closedZone = { ...openZone, y: 568 };
  t.live.wantLive(closedZone, compact);
  assert.equal(page.calls.length, 1);
  const showingFallback = !t.live.liveFrame.get();
  await t.refuse("start", "no-window");
  assert.deepEqual(last()?.arg, closedZone);
  assert.equal(showingFallback, true);
  await t.answer("start", { gen: 5, ...closedZone });
  t.frame(5, 1, closedZone, compact);
  assert.equal(t.live.liveFrame.get(), true);
  assert.equal(page.calls.length, 0);
});

test("a top taskbar starts a new capture for the same zone when Start resizes its window", async () => {
  const t = await load();
  await t.ready();
  const compact = t.resize(632);
  const zone = { x: 0, y: 0, w: 1520, h: 64 };
  t.live.wantLive(zone, compact);
  await t.answer("start", { gen: 3, ...zone });
  t.frame(3, 1, zone, compact);

  const expanded = t.resize(1048);
  // The resize has reached the viewport but the taskbar has yet to report its bounds.
  t.live.restartLive();
  assert.equal(page.calls.length, 0);
  t.live.wantLive(zone, expanded);
  assert.equal(t.live.liveFrame.get(), false);
  assert.deepEqual(last()?.arg, zone);
  t.frame(4, 1, zone, compact);
  assert.equal(t.live.liveFrame.get(), false);
  t.frame(5, 1, zone, expanded);
  assert.equal(t.live.liveFrame.get(), true);
  await t.answer("start", { gen: 5, ...zone });
  assert.equal(page.calls.length, 0);
});

test("rapid Start resizes discard the intervening capture even when the window returns to its first size", async () => {
  const t = await load();
  await t.ready();
  const compact = t.resize(632);
  const zone = { x: 0, y: 0, w: 1520, h: 64 };
  t.live.wantLive(zone, compact);
  await t.answer("start", { gen: 3, ...zone });
  t.frame(3, 1, zone, compact);

  t.live.wantLive(zone, t.resize(1048));
  t.live.wantLive(zone, t.resize(632));
  // A stale request can reach Rust after the window has already returned to its original size.
  t.frame(4, 1, zone, compact);
  assert.deepEqual(t.drawn.map((m) => m.gen), [3]);
  await t.answer("start", { gen: 4, ...zone });
  assert.deepEqual(last()?.arg, zone);
  t.frame(4, 2, zone, compact);
  assert.equal(t.live.liveFrame.get(), false);
  t.frame(5, 1, zone, compact);
  assert.equal(t.live.liveFrame.get(), true);
  await t.answer("start", { gen: 5, ...zone });
  assert.equal(page.calls.length, 0);

  // Auto-hide while a new capture is starting: the result still needs to be stopped.
  t.live.wantLive(zone, t.resize(1048));
  t.live.wantLive(null, t.resize(632));
  await t.answer("start", { gen: 6, ...zone });
  await t.answer("stop");
  assert.equal(page.calls.length, 0);
});

for (const edge of ["top", "bottom"] as const) {
  test(`Start keeps the ${edge} taskbar's glass live in the same capture session`, async () => {
    const t = await load();
    await t.ready();
    const crop = { x: 0, y: 0, w: 1520, h: 64 };
    const view = (height: number) => ({ ...t.resize(height), anchor: { edge, dpr: 2 } });
    const compact = view(632);
    const local = glassEdgeZone(crop, compact.h, edge);
    t.live.wantLive(crop, compact);
    assert.deepEqual([last()?.arg, last()?.edge], [crop, edge]);
    t.frame(3, 1, crop, compact);
    await t.answer("start", { gen: 3, ...crop });
    const original = textureMap({ left: 0, top: local.y / 2 }, 1, 2, local);

    for (const [i, height] of [1048, 632, 1048, 632].entries()) {
      const current = view(height);
      const currentZone = glassEdgeZone(crop, height, edge);
      t.live.wantLive(crop, current);
      assert.equal(t.live.liveFrame.get(), true);
      t.frame(3, 99, crop, { ...compact, anchor: { edge: edge === "top" ? "bottom" : "top" } });
      t.frame(3, 2 + i, crop, compact);
      assert.equal(t.drawn.at(-1)?.seq, 2 + i);
      assert.deepEqual(textureMap({ left: 0, top: currentZone.y / 2 }, 1, 2, glassEdgeZone(t.drawn.at(-1)!, height, edge)), original);
    }
    assert.deepEqual(page.log, ["exclude true", "stop", "start"]);

    t.live.wantLive(null, compact);
    await t.answer("stop");
    assert.equal(page.calls.length, 0);
  });
}

test("a real taskbar move invalidates an in-flight capture even when the crop has not changed", async () => {
  const t = await load();
  await t.ready();
  const viewport = { ...t.resize(632), anchor: { edge: "bottom", dpr: 2 } } as const;
  const crop = { x: 0, y: 0, w: 1520, h: 64 };
  t.live.wantLive(crop, viewport);
  t.live.moveLive();
  t.frame(3, 1, crop, viewport);
  assert.equal(t.drawn.length, 0);
  await t.answer("start", { gen: 3, ...crop });
  assert.equal(last()?.name, "start");
  t.frame(3, 2, crop, viewport);
  t.frame(4, 1, crop, viewport);
  assert.deepEqual(t.drawn.map((m) => m.gen), [4]);
  await t.answer("start", { gen: 4, ...crop });
  assert.equal(page.calls.length, 0);
});

test("a scale change replaces an anchored capture even when the physical window size is the same", async () => {
  const t = await load();
  await t.ready();
  const viewport = { ...t.resize(632), anchor: { edge: "top", dpr: 2 } } as const;
  const crop = { x: 0, y: 0, w: 1520, h: 64 };
  t.live.wantLive(crop, viewport);
  await t.answer("start", { gen: 3, ...crop });
  t.frame(3, 1, crop, viewport);
  Object.assign(globalThis, { innerWidth: 1520, innerHeight: 632, devicePixelRatio: 1 });
  t.live.wantLive(crop, { ...viewport, anchor: { edge: "top", dpr: 1 } });
  assert.equal(t.live.liveFrame.get(), false);
  assert.deepEqual([last()?.arg, last()?.edge], [crop, "top"]);
  await t.answer("start", { gen: 4, ...crop });
  t.frame(4, 1, crop, viewport);
  assert.equal(t.live.liveFrame.get(), true);
});

test("Rust ends a session before its start has answered: the answer counts as a refusal, and nothing is asked until something changes", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  t.frame(5, 1);
  page.stopped({ gen: 5, reason: "monitor" });
  assert.equal(t.live.liveFrame.get(), false);
  await t.answer("start", { gen: 5, ...ZONE });
  assert.equal(page.calls.length, 0);
  // No session is taken for running: the unlock starts one.
  page.session(UNLOCKED);
  assert.equal(last()?.name, "start");
});

test("a frame Rust posted before it ended the session, and that comes after, is not drawn", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  t.frame(3, 1);
  page.stopped({ gen: 3, reason: "device" });
  assert.equal(t.live.liveFrame.get(), false);
  t.frame(3, 2);
  assert.equal(t.live.liveFrame.get(), false);
  assert.equal(t.drawn.length, 1);
  // The end of an older session, while a newer one runs, changes nothing.
  t.live.restartLive();
  await t.answer("start", { gen: 5, ...ZONE });
  t.frame(5, 1);
  page.stopped({ gen: 3, reason: "device" });
  assert.equal(t.live.liveFrame.get(), true);
});

test("the switch turned off during a start: the exclusion goes back after the answer, and that session's frames are not drawn", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  page.settings.set({ themes: { glass: true, glassLive: false } });
  await t.answer("start", { gen: 3, ...ZONE });
  assert.equal(page.log.at(-1), "exclude false");
  t.frame(3, 1);
  assert.equal(t.live.liveFrame.get(), false);
  // On again: the exclusion, then the session.
  await t.answer("exclude");
  page.settings.set({ themes: { glass: true, glassLive: true } });
  assert.equal(page.log.at(-1), "exclude true");
  await t.answer("exclude");
  assert.equal(last()?.name, "start");
});

test("a start refused for the exclusion asks for the exclusion again, then starts", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await t.refuse("start", "not-excluded");
  assert.equal(page.log.at(-1), "exclude true");
  await t.answer("exclude");
  assert.equal(last()?.name, "start");
});

test("any other refusal waits for a change: the same zone asks for nothing, a moved window starts again, and so does another zone", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await t.refuse("start", "transparency-off");
  t.live.wantLive(NEED);
  assert.equal(page.calls.length, 0);
  t.live.restartLive();
  assert.equal(last()?.name, "start");
  await t.refuse("start", "transparency-off");
  assert.equal(page.calls.length, 0);
  t.live.wantLive({ x: 410, y: 0, w: 700, h: 132 });
  assert.deepEqual(last()?.arg, { x: 362, y: 0, w: 796, h: 132 });
});

test("after a new start the frames of the session before are not drawn", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  t.frame(3, 1);
  t.live.restartLive();
  t.frame(3, 2);
  assert.equal(t.drawn.length, 1);
  await t.answer("start", { gen: 5, ...ZONE });
  t.frame(5, 1);
  // Nor an older frame of the same session.
  t.frame(5, 1);
  assert.equal(t.drawn.length, 2);
});

test("locked: Rust ends the session, and the unlock starts a new one", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  page.stopped({ gen: 3, reason: "locked" });
  page.session({ ...UNLOCKED, locked: true });
  assert.equal(page.calls.length, 0);
  page.session(UNLOCKED);
  assert.equal(last()?.name, "start");
});

test("without a glass layer to draw it (unmounted, its WebGL context lost) the session stops, and a new one starts when the layer is back", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  t.frame(3, 1);
  t.live.setLiveRenderer(null);
  assert.equal(t.live.liveFrame.get(), false);
  assert.equal(last()?.name, "stop");
  // The window moved meanwhile: nothing to start.
  t.live.restartLive();
  await t.answer("stop");
  assert.equal(page.calls.length, 0);
  t.live.setLiveRenderer(t.layer);
  assert.equal(last()?.name, "start");
});

test("the glass layer lost during a start that a restart follows: the session just started is stopped", async () => {
  const t = await load();
  await t.ready();
  t.live.wantLive(NEED);
  await flush();
  t.live.restartLive();
  t.live.setLiveRenderer(null);
  await t.answer("start", { gen: 3, ...ZONE });
  assert.equal(last()?.name, "stop");
});

test("the exclusion refused at load: the session a page before may have left is stopped all the same, and nothing more until the switch changes", async () => {
  const t = await load();
  await t.refuse("exclude", "exclude-failed");
  assert.equal(page.log.at(-1), "stop");
  await t.answer("stop");
  t.live.wantLive(NEED);
  assert.equal(page.calls.length, 0);
  page.settings.set({ themes: { glass: true, glassLive: false } });
  assert.equal(page.calls.length, 0);
  page.settings.set({ themes: { glass: true, glassLive: true } });
  assert.equal(page.log.at(-1), "exclude true");
});

test("the exclusion refused at load with a restart asked for meanwhile (the window placed, the layer back): the stop all the same", async () => {
  const t = await load();
  t.live.wantLive(NEED);
  t.live.restartLive();
  await t.refuse("exclude", "exclude-failed");
  assert.deepEqual(page.log, ["exclude true", "stop"]);
});

test("the switch turned off while the exclusion is out, which is then refused: on again, the exclusion is asked for again", async () => {
  const t = await load();
  page.settings.set({ themes: { glass: true, glassLive: false } });
  await t.refuse("exclude", "exclude-failed");
  await t.answer("stop");
  assert.equal(page.calls.length, 0);
  page.settings.set({ themes: { glass: true, glassLive: true } });
  assert.deepEqual(page.log, ["exclude true", "stop", "exclude true"]);
});

test("a zone the shape has outgrown starts at once, one inside the running zone once it has settled", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  // A notice card: wider and taller than the zone.
  t.live.wantLive({ x: 410, y: 0, w: 700, h: 132 });
  assert.deepEqual(last()?.arg, { x: 362, y: 0, w: 796, h: 132 });
  await t.answer("start", { gen: 5, x: 362, y: 0, w: 796, h: 132 });
  // Back to the row: much smaller, inside the zone that runs.
  t.live.wantLive(NEED);
  assert.equal(page.calls.length, 0);
  await new Promise((done) => setTimeout(done, LIVE_SETTLE_MS + 30));
  assert.deepEqual(last()?.arg, ZONE);
});

test("the window moved while a zone change waited: a new session even when the change comes to nothing", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  t.live.wantLive({ x: 560, y: 0, w: 400, h: 100 });
  t.live.restartLive();
  assert.equal(page.calls.length, 0);
  t.live.wantLive(NEED);
  assert.deepEqual(last()?.arg, ZONE);
});

test("the window moved while a zone change waited, and the change went through: its session is the new one, and no other follows", async () => {
  const t = await load();
  await t.ready();
  await t.run(3);
  t.live.wantLive({ x: 560, y: 0, w: 400, h: 100 });
  t.live.restartLive();
  await new Promise((done) => setTimeout(done, LIVE_SETTLE_MS + 30));
  await t.answer("start", { gen: 5, x: 512, y: 0, w: 496, h: 100 });
  t.live.wantLive({ x: 560, y: 0, w: 400, h: 100 });
  assert.equal(page.calls.length, 0);
});

test("a start carries the frames a second set, as a whole number: Rust reads no other", async () => {
  // A hand edit, which the other windows adopt as saved.
  const t = await load({ glass: true, glassLive: true, glassFps: 29.6 });
  await t.ready();
  t.live.wantLive(NEED);
  assert.deepEqual([last()?.name, last()?.arg, last()?.fps], ["start", ZONE, 30]);
});

test("a new rate is a new session for the same zone; the same rate, or a rate with no zone wanted, asks for nothing", async () => {
  const t = await load({ glass: true, glassLive: true, glassFps: 10 });
  await t.ready();
  await t.run(3);
  page.settings.set({ themes: { glass: true, glassLive: true, glassFps: 30 } });
  assert.equal(page.calls.length, 1);
  assert.deepEqual([last()?.name, last()?.arg, last()?.fps], ["start", ZONE, 30]);
  await t.answer("start", { gen: 5, ...ZONE });
  page.settings.set({ themes: { glass: true, glassLive: true, glassFps: 30 } });
  assert.equal(page.calls.length, 0);
  t.live.wantLive(null);
  await t.answer("stop");
  page.settings.set({ themes: { glass: true, glassLive: true, glassFps: 20 } });
  assert.equal(page.calls.length, 0);
});
