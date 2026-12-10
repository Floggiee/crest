import { useEffect, useRef, useState, type RefObject } from "react";
import type { MotionValue } from "motion/react";
import { useStill } from "../design/still";
import { publishMirror } from "../mirror/publisher";
import { display } from "../platform/services";

/** The main notch is the only publisher. Wake it on real changes and batch the moving widgets. */
export function useMirror(root: RefObject<HTMLElement | null>, enabled: boolean, closed: boolean, shapeMoving: RefObject<boolean>, top: MotionValue<number>) {
  const [visible, setVisible] = useState(false);
  const still = useStill();
  const ids = useRef(new WeakMap<Element, string>());
  const nextId = useRef(0);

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

    return publishMirror(el, ids.current, () => String(++nextId.current), () => !shapeMoving.current && !top.isAnimating(), still, {
      picture: display.mirror, motion: display.mirrorMotion,
    });
  }, [root, enabled, closed, visible, shapeMoving, top, still]);
}
