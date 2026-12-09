/**
 * The open panel takes a new tool's height at once while the shape that clips it springs there (NotchShape), so a tool bar at the
 * bottom would land below the edge and be cut off until the shape caught up (#155). Instead it rides the shape's bottom edge: `gap`
 * (px) is how far the edge, `h` as it springs, is from the shape's `target`; negative while it grows, positive while it shrinks.
 * Not while the panel opens: the shape then grows from the closed notch and the bar keeps its place, until the shape first reaches
 * the panel (`settled`). Only in the direction of the change (`dir`, taken when the target changes): the spring's overshoot past the
 * target leaves the bar where it lands, or it bobbed with the bounce at the end of each opening and switch (#172).
 */
export type Ride = { settled: boolean; target: number; dir: -1 | 0 | 1 };

/** Before the panel opens. */
export const RIDE_START: Ride = { settled: false, target: Number.NaN, dir: 0 };

export function rideGap(h: number, target: number, ride: Ride): { gap: number; ride: Ride } {
  // `|| 0`: a rounded -0.4 is -0.
  const raw = Math.round(h - target) || 0;
  const dir = ride.target === target ? ride.dir : raw < 0 ? -1 : raw > 0 ? 1 : 0;
  if (!ride.settled && raw !== 0) return { gap: 0, ride: { settled: false, target, dir } };
  const gap = (dir < 0 ? Math.min(raw, 0) : dir > 0 ? Math.max(raw, 0) : 0) || 0;
  return { gap, ride: { settled: true, target, dir } };
}
