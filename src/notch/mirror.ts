import { useEffect, useRef, type RefObject } from "react";
import type { MotionValue } from "motion/react";
import { display } from "../platform/services";

/*
 * "All monitors": the other monitors show a copy of the closed notch (src-tauri/src/mirror.rs, page mirror.html). This window
 * stays the only one that runs the app; while the notch is closed it sends its markup, a few times a second while it changes
 * (an equalizer moves every frame), and the copies draw it with the same styles. Images go only when they change.
 */

const EVERY_MS = 250;

/** The markup of `root` with its `data:` images taken out by index (mirror.rs Picture), so a cover is not sent four times a second. */
export function picture(root: Element): { html: string; images: string[] } {
  const copy = root.cloneNode(true) as Element;
  // The copies keep the closed notch's colour: the live glass (src/notch/glass/live.ts) shows this screen, and its canvas comes over empty.
  copy.querySelectorAll("canvas").forEach((c) => c.remove());
  copy.querySelectorAll<HTMLElement>("[data-notch-shape]").forEach((s) => s.style.setProperty("--shape", "var(--notch-closed)"));
  const images: string[] = [];
  copy.querySelectorAll("img").forEach((img) => {
    const src = img.getAttribute("src");
    if (!src?.startsWith("data:")) return;
    img.setAttribute("data-mirror-img", String(images.push(src) - 1));
    img.removeAttribute("src");
  });
  return { html: copy.outerHTML, images };
}

/** Publishes a settled closed notch when the copies have a live source. */
export function useMirror(root: RefObject<HTMLElement | null>, active: boolean, shapeMoving: RefObject<boolean>, top: MotionValue<number>) {
  const last = useRef<{ key: string; images: string[] } | null>(null);
  useEffect(() => {
    if (!active) return;
    const take = () => {
      // Keep the last complete shape until the main notch has settled.
      if (shapeMoving.current || top.isAnimating()) return;
      const el = root.current, hit = el?.querySelector("[data-notch-hit]");
      // The panel still fading out is not the closed notch.
      if (!el || !hit || el.querySelector("[data-open-panel]")) return;
      const { html, images } = picture(el);
      const doc = document.documentElement, css = doc.style.cssText, theme = doc.dataset.theme ?? "", { lang, dir } = doc;
      const design = doc.dataset.design ?? "crest";
      const sent = last.current;
      const same = sent !== null && images.length === sent.images.length && images.every((src, i) => src === sent.images[i]);
      const { x, y, width: w, height: h } = hit.getBoundingClientRect();
      const key = `${theme}|${design}|${lang}|${dir}|${css}|${x},${y},${w},${h}|${html}`;
      if (key === sent?.key && same) return;
      last.current = { key, images };
      display.mirror({ html, root: css, theme, design, lang, dir, images: same ? null : images }, { x, y, w, h });
    };
    take();
    const id = window.setInterval(take, EVERY_MS);
    return () => window.clearInterval(id);
  }, [active, root, shapeMoving, top]);
}
