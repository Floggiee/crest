import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { publishMirror, type MirrorTransport } from "./publisher.ts";

class Element {
  private readonly attrs = new Map<string, string>();
  style = { length: 0, transform: "", opacity: "1", filter: "", getPropertyValue: () => "", removeProperty() {} };
  setAttribute(name: string, value: string) { this.attrs.set(name, value); }
  hasAttribute(name: string) { return this.attrs.has(name); }
  removeAttribute(name: string) { this.attrs.delete(name); }
}

class Root extends Element {
  widget = new Element();
  outerHTML = "<root><widget/></root>";
  querySelector(selector: string) {
    return selector === "[data-notch-hit]" ? { getBoundingClientRect: () => ({ x: 0, y: 0, width: 400, height: 30 }) } : null;
  }
  querySelectorAll() { return [this.widget]; }
  cloneNode() {
    const root = new Root();
    root.outerHTML = this.outerHTML;
    return root;
  }
  contains(element: Element) { return element === this.widget; }
}

function harness(t: TestContext) {
  let time = 0, nextTimer = 0, nextId = 0;
  const timers = new Map<number, { at: number; run: () => void }>();
  t.mock.method(performance, "now", () => time);
  let observer!: Mutation, resize!: Resize;
  let stop = () => {};
  class Mutation {
    active = false;
    readonly notify: (records: object[]) => void;
    constructor(notify: (records: object[]) => void) {
      this.notify = notify;
      observer = this;
    }
    observe() { this.active = true; }
    disconnect() { this.active = false; }
  }
  class Resize {
    active = false;
    constructor() { resize = this; }
    observe() { this.active = true; }
    disconnect() { this.active = false; }
  }
  const globals = {
    window: {
      setTimeout(run: () => void, delay: number) {
        timers.set(++nextTimer, { at: time + delay, run });
        return nextTimer;
      },
      clearTimeout(id: number) { timers.delete(id); },
    },
    document: { documentElement: { style: { cssText: "" }, dataset: {}, lang: "en", dir: "ltr" } },
    HTMLElement: Element,
    SVGElement: class {},
    HTMLImageElement: class {},
    HTMLCanvasElement: class {},
    MutationObserver: Mutation,
    ResizeObserver: Resize,
  };
  const originals = Object.keys(globals).map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const);
  for (const [name, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  }
  t.after(() => {
    stop();
    for (const [name, original] of originals) {
      if (original) Object.defineProperty(globalThis, name, original);
      else Reflect.deleteProperty(globalThis, name);
    }
  });
  const root = new Root();
  const pictures: Parameters<MirrorTransport["picture"]>[0][] = [];
  const motion: Parameters<MirrorTransport["motion"]>[0][] = [];
  const flush = () => new Promise<void>((done) => setImmediate(done));
  return {
    root, pictures, motion, flush,
    observing: () => observer.active && resize.active,
    pending: () => timers.size,
    opacity(value: string) {
      root.widget.style.opacity = value;
      if (observer.active) observer.notify([{ target: root.widget, attributeName: "style" }]);
    },
    start(paused = false, onPicture = async () => {}) {
      const publisher = publishMirror(root as unknown as globalThis.Element, new WeakMap(), () => String(++nextId), false, {
        picture: async (picture) => { pictures.push(picture); await onPicture(); },
        motion: async (update) => { motion.push(update); },
      }, paused);
      stop = publisher.stop;
      return publisher;
    },
    async advance(ms: number) {
      const end = time + ms;
      for (;;) {
        const next = [...timers].sort((a, b) => a[1].at - b[1].at)[0];
        if (!next || next[1].at > end) break;
        const [id, timer] = next;
        timers.delete(id);
        time = timer.at;
        timer.run();
        await flush();
      }
      time = end;
      await flush();
    },
  };
}

test("mirror observation and messages stop through a transition and resume with the latest motion", async (t) => {
  const page = harness(t);
  const publisher = page.start();
  await page.advance(0);
  assert.equal(page.pictures.length, 1);
  page.opacity("0.9");
  assert.equal(page.pending(), 1);
  publisher.setPaused(true);
  assert.equal(page.observing(), false);
  assert.equal(page.pending(), 0);

  for (const opacity of ["0.8", "0.4", "0.1"]) {
    page.opacity(opacity);
    await page.advance(60);
  }
  assert.equal(page.motion.length, 0);
  publisher.setPaused(false);
  // A second transition interrupts before the settled picture can be taken.
  publisher.setPaused(true);
  page.opacity("");
  await page.advance(300);
  assert.equal(page.motion.length, 0);
  assert.equal(page.pictures.length, 1);

  publisher.setPaused(false);
  assert.equal(page.observing(), true);
  await page.advance(0);
  assert.equal(page.pictures.length, 1);
  assert.deepEqual(Object.values(page.motion[0].samples), [["", "", "", ""]]);
  assert.equal(page.motion.length, 1);
});

test("a publisher created during a transition sends only the settled picture", async (t) => {
  const page = harness(t);
  const publisher = page.start(true);
  page.root.outerHTML = "<root>intermediate</root>";
  await page.advance(300);
  assert.equal(page.pending(), 0);
  assert.equal(page.pictures.length, 0);
  page.root.outerHTML = "<root>settled</root>";
  publisher.setPaused(false);
  await page.advance(0);
  assert.deepEqual(page.pictures.map((p) => p.html), ["<root>settled</root>"]);
});

test("an in-flight picture can finish during a transition without scheduling more work", async (t) => {
  const page = harness(t);
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => { finish = resolve; });
  const publisher = page.start(false, () => pending);
  await page.advance(0);
  page.opacity("0.4");
  publisher.setPaused(true);
  finish();
  await page.advance(300);
  assert.equal(page.pending(), 0);
  assert.equal(page.motion.length, 0);
  assert.equal(page.pictures.length, 1);
  page.root.outerHTML = "<root>updated notice</root>";
  publisher.setPaused(false);
  await page.advance(0);
  assert.equal(page.pictures.at(-1)?.html, "<root>updated notice</root>");
  assert.equal(page.pictures.length, 2);
  assert.equal(page.motion.length, 0);
});
