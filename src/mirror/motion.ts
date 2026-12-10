import { playbackTime, type CyclePlayback } from "../notch/row/cycles";
import { MOTION_STYLES, SAMPLE_MS, type MotionSamples, type MotionStyles } from "./protocol";

const CYCLE = "data-mirror-cycle";
const EMPTY: MotionStyles = ["", "", "", ""];
const x = (px: number) => `translateX(${px}px)`;
type Styled = HTMLElement | SVGElement;
type AnimatedCycle = { descriptor: string; animation?: Animation };
type SampledNode = { node: Styled; values: MotionStyles; animation?: Animation };

/** The mirror runs browser animations only. Source-side React, audio and pointer polling stay in the main notch. */
export class MirrorAnimations {
  private cycles = new Map<HTMLElement, AnimatedCycle>();
  private sampled = new Map<string, SampledNode>();
  private readonly root: Element;

  constructor(root: Element) { this.root = root; }

  cyclesFromPicture(still: boolean) {
    const next = new Map<HTMLElement, AnimatedCycle>();
    for (const node of this.root.querySelectorAll<HTMLElement>(`[${CYCLE}]`)) {
      const descriptor = still ? "" : node.getAttribute(CYCLE) ?? "";
      const old = this.cycles.get(node);
      if (old?.descriptor === descriptor) {
        next.set(node, old);
        continue;
      }
      old?.animation?.cancel();
      next.set(node, { descriptor, animation: this.playCycle(node, descriptor) });
    }
    for (const [node, old] of this.cycles) if (!next.has(node)) old.animation?.cancel();
    this.cycles = next;
  }

  private playCycle(node: HTMLElement, descriptor: string): Animation | undefined {
    if (!descriptor) {
      node.style.removeProperty("transform");
      node.style.removeProperty("opacity");
      return;
    }
    const cycle = JSON.parse(descriptor) as CyclePlayback;
    node.style.transform = x(cycle.rest.x);
    node.style.opacity = String(cycle.rest.opacity);
    const position = playbackTime(cycle, performance.timeOrigin + performance.now());
    if (cycle.laps !== null && position >= cycle.laps * cycle.duration) return;
    const animation = node.animate(cycle.frames.map(({ offset, x: shift, opacity, easing }) => ({
      offset, transform: x(shift), opacity, ...(easing ? { easing } : {}),
    })), { duration: cycle.duration, iterations: cycle.laps ?? Infinity });
    if (cycle.runningSince === null) animation.pause();
    animation.currentTime = position;
    return animation;
  }

  samplesFromPicture(samples: MotionSamples, animate: boolean) {
    const next = new Map<string, SampledNode>();
    for (const node of this.root.querySelectorAll<Styled>("[data-mirror-sample]")) {
      const id = node.dataset.mirrorKey!;
      const old = this.sampled.get(id);
      const target = old?.node === node ? old : { node, values: EMPTY };
      next.set(id, target);
      this.sample(target, samples[id] ?? EMPTY, animate);
    }
    for (const [id, old] of this.sampled) if (next.get(id) !== old) old.animation?.cancel();
    this.sampled = next;
  }

  samplesFromUpdate(samples: MotionSamples, animate: boolean) {
    for (const [id, values] of Object.entries(samples)) {
      const target = this.sampled.get(id);
      if (target) this.sample(target, values, animate);
    }
  }

  private sample(target: SampledNode, values: MotionStyles, animate: boolean) {
    if (!values.some((value, i) => value !== target.values[i])) return;
    const from: Keyframe = {}, to: Keyframe = {};
    const current = animate && target.animation?.playState === "running" ? getComputedStyle(target.node) : null;
    for (const [i, name] of MOTION_STYLES.entries()) {
      const before = current?.getPropertyValue(name) || target.values[i];
      if (animate && before && values[i] && before !== values[i]) {
        const property = name === "stroke-dashoffset" ? "strokeDashoffset" : name;
        from[property] = before;
        to[property] = values[i];
      }
    }
    target.animation?.cancel();
    for (const [i, name] of MOTION_STYLES.entries()) target.node.style.setProperty(name, values[i]);
    target.values = values;
    target.animation = Object.keys(to).length ? target.node.animate([from, to], { duration: SAMPLE_MS }) : undefined;
  }

  stop() {
    for (const cycle of this.cycles.values()) cycle.animation?.cancel();
    for (const target of this.sampled.values()) {
      target.animation?.cancel();
      for (const name of MOTION_STYLES) target.node.style.removeProperty(name);
    }
    this.cycles.clear();
    this.sampled.clear();
  }
}
