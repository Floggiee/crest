/** How often the Hardware tool reads while it is shown, in seconds, chosen on its tab (#103, #180). */
export const INTERVALS = [0.5, 1, 2, 3, 5] as const;
export type Interval = (typeof INTERVALS)[number];

/** A saved interval as it can be used: once a second for anything else. */
export const normalizeInterval = (v: unknown): Interval => (INTERVALS.includes(v as Interval) ? (v as Interval) : 1);

/** The closed notch's readings (and the bar's): "auto" is their own rhythm (store.ts rhythm), or one of the tool's intervals (#180). */
export type RowInterval = "auto" | Interval;
export const normalizeRowInterval = (v: unknown): RowInterval => (INTERVALS.includes(v as Interval) ? (v as Interval) : "auto");

/**
 * How many one-second values a read adds to the history: the seconds passed, rounded, with the rest carried to the next read, so reads
 * every half second add one value a second and a read a little late or early still adds one. At most one poll's worth after a pause.
 */
export function historySteps(owed: number, elapsedMs: number, pollMs: number): { steps: number; owed: number } {
  const due = owed + elapsedMs, cap = Math.max(1, Math.round(pollMs / 1000));
  const steps = Math.max(0, Math.round(due / 1000));
  return steps > cap ? { steps: cap, owed: 0 } : { steps, owed: due - steps * 1000 };
}
