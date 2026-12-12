import { changedSample, MOTION_STYLES, SAMPLE_MS, type MirrorMotion, type MirrorPicture, type MotionSamples, type MotionStyles } from "./protocol.ts";

const PICTURE_MS = 250;
const WIDGETS = "[data-mirror-widgets] *";
const CYCLE = "data-mirror-cycle";
const EMPTY: MotionStyles = ["", "", "", ""];
let sequence = Math.floor(performance.timeOrigin * 1000);

type Styled = HTMLElement | SVGElement;
type Tracked = { id: string; cycle: boolean; fixed: string };

function styled(element: Node): element is Styled {
  return element instanceof HTMLElement || element instanceof SVGElement;
}

const readMotion = (style: CSSStyleDeclaration): MotionStyles => [
  style.transform, style.opacity, style.filter, style.getPropertyValue("stroke-dashoffset"),
];

function fixedStyle(style: CSSStyleDeclaration, owned: readonly string[]): string {
  let signature = "";
  for (let i = 0; i < style.length; i++) {
    const name = style.item(i);
    if (!owned.includes(name)) signature += `${name}:${style.getPropertyValue(name)}${style.getPropertyPriority(name)};`;
  }
  return signature;
}

const ownedStyles = (cycle: boolean): readonly string[] => cycle ? ["transform", "opacity"] : MOTION_STYLES;

/** Serializes the settled shape and content. Inline animation values travel separately from the markup. */
export function picture(root: Element, ids: WeakMap<Element, string>, nextId: () => string) {
  const copy = root.cloneNode(true) as Element;
  const originals = [root, ...root.querySelectorAll("*")];
  const copies = [copy, ...copy.querySelectorAll("*")];
  const widgets = new Set(root.querySelectorAll(WIDGETS));
  const tracked = new Map<Styled, Tracked>();
  const motion: MotionSamples = {};
  const images: string[] = [];

  for (const [i, source] of originals.entries()) {
    const node = copies[i];
    if (node instanceof HTMLCanvasElement) {
      node.remove();
      continue;
    }
    const id = ids.get(source) ?? nextId();
    ids.set(source, id);
    node.setAttribute("data-mirror-key", id);
    if (styled(source) && styled(node)) {
      if (source.hasAttribute("data-notch-shape")) node.style.setProperty("--shape", "var(--notch-closed)");
      if (widgets.has(source)) {
        const cycle = source.hasAttribute(CYCLE);
        const owned = ownedStyles(cycle);
        tracked.set(source, { id, cycle, fixed: fixedStyle(source.style, owned) });
        for (const name of owned) node.style.removeProperty(name);
        // The markup stays the same when the first inline animation value appears.
        if (!node.style.length) node.removeAttribute("style");
        if (!cycle) {
          node.setAttribute("data-mirror-sample", "");
          const sample = readMotion(source.style);
          if (sample.some(Boolean)) motion[id] = sample;
        }
      }
    }
    if (node instanceof HTMLImageElement) {
      const src = node.getAttribute("src");
      if (src?.startsWith("data:")) {
        node.setAttribute("data-mirror-img", String(images.push(src) - 1));
        node.removeAttribute("src");
      }
    }
  }
  return { html: copy.outerHTML, images, tracked, motion };
}

export type MirrorTransport = {
  picture: (picture: MirrorPicture, rect: { x: number; y: number; w: number; h: number }) => Promise<void>;
  motion: (update: MirrorMotion) => Promise<void>;
};

/** Publishes the closed notch while at least one mirror is visible. */
export function publishMirror(el: Element, ids: WeakMap<Element, string>, nextId: () => string, still: boolean, transport: MirrorTransport, paused: boolean) {
  let last: { key: string; revision: number; imageRevision: number; images: string[] } | null = null;
  let tracked = new Map<Styled, Tracked>(), sentMotion: MotionSamples = {};
  let dirtyPicture = true, retryPictureAt = 0;
  const dirtyMotion = new Set<Styled>();
  let live = true, busy = false, timer = 0, scheduledAt = Infinity;
  let pictureAt = -Infinity, sampleAt = -Infinity;

  const take = async (): Promise<boolean> => {
    const hit = el.querySelector("[data-notch-hit]");
    if (!hit || el.querySelector("[data-open-panel]")) return false;
    const next = picture(el, ids, nextId);
    tracked = next.tracked;
    const doc = document.documentElement;
    const { x, y, width: w, height: h } = hit.getBoundingClientRect();
    const css = doc.style.cssText, theme = doc.dataset.theme ?? "", design = doc.dataset.design ?? "crest", { lang, dir } = doc;
    const key = JSON.stringify([theme, design, lang, dir, css, still, x, y, w, h, next.html]);
    const sameImages = last !== null && next.images.length === last.images.length
      && next.images.every((src, i) => src === last?.images[i]);
    if (key === last?.key && sameImages) {
      // Motion can change while the observers are disconnected and leave the markup identical.
      for (const [node, { id, cycle }] of tracked) {
        if (!cycle && changedSample(sentMotion[id], next.motion[id] ?? EMPTY)) dirtyMotion.add(node);
      }
      return true;
    }

    const revision = ++sequence;
    const imageRevision = sameImages && last ? last.imageRevision : revision;
    const snapshot: MirrorPicture = {
      revision, sequence: revision, html: next.html, root: css, theme, design, lang, dir, still,
      imageRevision, images: sameImages ? null : next.images, motion: next.motion,
    };
    dirtyMotion.clear();
    await transport.picture(snapshot, { x, y, w, h });
    last = { key, revision, imageRevision, images: next.images };
    sentMotion = next.motion;
    return true;
  };

  const sample = async () => {
    if (!last) return;
    const samples: MotionSamples = {};
    for (const node of dirtyMotion) {
      const effect = tracked.get(node);
      if (!effect || effect.cycle || !el.contains(node)) continue;
      const values = readMotion(node.style);
      if (changedSample(sentMotion[effect.id], values)) samples[effect.id] = values;
    }
    dirtyMotion.clear();
    if (Object.keys(samples).length) {
      await transport.motion({ revision: last.revision, sequence: ++sequence, samples });
      Object.assign(sentMotion, samples);
    }
  };

  const pictureDue = () => dirtyPicture ? Math.max(pictureAt + PICTURE_MS, retryPictureAt) : Infinity;
  const sampleDue = () => dirtyMotion.size && last ? sampleAt + SAMPLE_MS : Infinity;
  const schedule = () => {
    if (!live || paused || busy) return;
    const now = performance.now();
    const due = Math.max(now, Math.min(pictureDue(), sampleDue()));
    if (due >= scheduledAt) return;
    window.clearTimeout(timer);
    scheduledAt = due;
    timer = window.setTimeout(() => void flush(), due - now);
  };

  const flush = async () => {
    const now = performance.now();
    scheduledAt = Infinity;
    if (!live || paused) return;
    busy = true;
    try {
      if (now >= pictureDue()) {
        dirtyPicture = false;
        const taken = await take();
        dirtyPicture ||= !taken;
        if (taken) pictureAt = now;
        else retryPictureAt = now + SAMPLE_MS;
      }
      if (live && !paused && now >= sampleDue()) {
        sampleAt = now;
        await sample();
      }
    } catch {
      // Another DOM change or a resume can still publish after a transport failure.
    } finally {
      busy = false;
      schedule();
    }
  };

  const observer = new MutationObserver((mutations) => {
    if (!live || paused) return;
    const styles = new Set<Styled>();
    for (const mutation of mutations) {
      if (mutation.attributeName === "style" && styled(mutation.target)) styles.add(mutation.target);
      else dirtyPicture = true;
    }
    for (const node of styles) {
      const effect = tracked.get(node);
      if (!effect || effect.fixed !== fixedStyle(node.style, ownedStyles(effect.cycle))) dirtyPicture = true;
      else if (!effect.cycle) dirtyMotion.add(node);
    }
    schedule();
  });
  const size = new ResizeObserver(() => {
    if (!live || paused) return;
    dirtyPicture = true;
    schedule();
  });
  const observe = () => {
    observer.observe(el, { subtree: true, childList: true, characterData: true, attributes: true });
    observer.observe(document.documentElement, { attributeFilter: ["style", "lang", "dir", "data-theme", "data-design"] });
    const hit = el.querySelector("[data-notch-hit]");
    if (hit) size.observe(hit);
    schedule();
  };
  const disconnect = () => {
    observer.disconnect();
    size.disconnect();
    window.clearTimeout(timer);
    scheduledAt = Infinity;
  };
  if (!paused) observe();
  return {
    setPaused(next: boolean) {
      if (!live || next === paused) return;
      paused = next;
      if (paused) {
        disconnect();
        dirtyPicture = true;
        dirtyMotion.clear();
      } else {
        observe();
      }
    },
    stop() {
      live = false;
      disconnect();
    },
  };
}
