import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import type { MotionValue } from "motion/react";
import { useStill } from "../design/still";
import { publishMirror } from "../mirror/publisher";
import { display } from "../platform/services";

/** The main notch is the only publisher. Wake it on real changes and batch the moving widgets. */
export function useMirror(root: RefObject<HTMLElement | null>, enabled: boolean, closed: boolean, top: MotionValue<number>) {
  const [visible, setVisible] = useState(false);
  const still = useStill();
  const ids = useRef(new WeakMap<Element, string>());
  const nextId = useRef(0);
  const publisher = useRef<ReturnType<typeof publishMirror> | null>(null);
  const holds = useRef(0);
  const update = useCallback(() => publisher.current?.setPaused(holds.current > 0 || top.isAnimating()), [top]);
  const hold = useCallback(() => {
    holds.current++;
    update();
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      holds.current--;
      update();
    };
  }, [update]);

  useEffect(() => {
    if (!enabled) return;
    let live = true, received = false;
    const off = display.onMirrorActive((active) => {
      received = true;
      if (live) setVisible(active);
    });
    void off.then(() => display.mirrorActive()).then((active) => {
      if (live && !received) setVisible(active);
    }).catch(() => {});
    return () => {
      live = false;
      setVisible(false);
      void off.then((cancel) => cancel()).catch(() => {});
    };
  }, [enabled]);

  useEffect(() => {
    const el = root.current;
    if (!enabled || !closed || !visible || !el) return;

    const active = publishMirror(el, ids.current, () => String(++nextId.current), still, {
      picture: display.mirror, motion: display.mirrorMotion,
    }, holds.current > 0 || top.isAnimating());
    publisher.current = active;
    // Motion clears isAnimating after its completion/cancellation event. Recheck after it updates the value.
    const settled = () => queueMicrotask(update);
    const off = [top.on("animationStart", update), top.on("animationComplete", settled), top.on("animationCancel", settled)];
    return () => {
      publisher.current = null;
      active.stop();
      off.forEach((cancel) => cancel());
    };
  }, [root, enabled, closed, visible, top, still, update]);

  return hold;
}
