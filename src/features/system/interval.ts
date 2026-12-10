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

/** `steps` values on to `v`: linear from the line's last value, so a slow read still adds one value a second; `v` each after a gap or on a new line. */
export function filled(prev: readonly number[], v: number, steps: number): number[] {
  const from = prev.at(-1);
  if (steps === 1 || from === undefined || Number.isNaN(from)) return Array<number>(steps).fill(v);
  return Array.from({ length: steps }, (_, i) => from + ((v - from) * (i + 1)) / steps);
}

/** Every adapter's last `keep` seconds by key (#194): a read adds its load, one without a load or not read gaps, and a line of only gaps goes. */
export function addGpuLines(prev: Record<string, number[]>, gpus: readonly { key: string; usage: number | null }[], steps: number, keep: number): Record<string, number[]> {
  if (steps === 0) return prev;
  const out: Record<string, number[]> = {};
  for (const key of new Set([...Object.keys(prev), ...gpus.map((g) => g.key)])) {
    const line = prev[key] ?? [];
    const next = [...line, ...filled(line, gpus.find((g) => g.key === key)?.usage ?? Number.NaN, steps)].slice(-keep);
    if (next.some(Number.isFinite)) out[key] = next;
  }
  return out;
}
