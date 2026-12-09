import { useLayoutEffect, useRef, type ReactNode } from "react";
import { animate, motion, useMotionValue, useReducedMotion } from "motion/react";
import { springs } from "../../../design/motion";
import { NOTCH_EAR } from "../look";
import type { BarEdge } from "../model";

/** As wide as its buttons, springing to a new width when one comes or goes (at once with reduced motion). */
export function Capsule({ height, radius, background, gap, attached, children }: { height: number; radius: number; background: string; gap: number; attached?: BarEdge; children: ReactNode }) {
  const content = useRef<HTMLDivElement>(null);
  // A motion value set from the observer: Motion's first change after mount would not spring through `animate`.
  const width = useMotionValue(0);
  const reduced = useReducedMotion() === true;
  useLayoutEffect(() => {
    const el = content.current!;
    // The first width before the first paint, at once.
    width.jump(el.offsetWidth);
    const observer = new ResizeObserver(() => {
      if (reduced) width.jump(el.offsetWidth);
      else animate(width, el.offsetWidth, springs.glide);
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
      width.stop();
    };
  }, [width, reduced]);
  const corners = `${radius}px ${radius}px`;
  const borderRadius = attached === "top" ? `0 0 ${corners}` : attached === "bottom" ? `${corners} 0 0` : radius;
  return (
    // Not clipped, so the names show above it: while it springs wider, a new button stands past its edge for a moment.
    <motion.div className="relative flex justify-center self-center text-label" style={{ height, borderRadius, background, width }}>
      {attached && (["left", "right"] as const).map((side) => (
        <span
          key={side}
          aria-hidden
          className="pointer-events-none absolute"
          style={{
            [side]: 0.5 - NOTCH_EAR,
            [attached]: 0,
            width: NOTCH_EAR,
            height: NOTCH_EAR,
            background: `radial-gradient(circle farthest-side at ${side === "left" ? "0%" : "100%"} ${attached === "top" ? "100%" : "0%"}, transparent calc(100% - 0.75px), ${background} 100%)`,
          }}
        />
      ))}
      <div ref={content} className="flex shrink-0 px-1" style={{ gap }}>
        {children}
      </div>
    </motion.div>
  );
}
