import { settings } from "../settings/store";
import { useNowPlaying, livePosition } from "../platform/media";
import { useSecondTick } from "../features/timer/store";
import { lineProgressFill } from "./collapsed";

/** The song's progress along the idle line, as thick as the line: moved once a second with a 1 s linear transition, only while playing. `along`: the upright axis the edge runs on. */
export function LineProgress({ along }: { along: "x" | "y" }) {
  const s = settings.use();
  const on = s.closed.lineProgress;
  const np = useNowPlaying();
  const playing = on && !!np?.isPlaying && np.duration > 0;
  useSecondTick(playing);
  if (!playing || !np) return null;
  const f = Math.min(1, Math.max(0, livePosition(np) / np.duration));
  return (
    <span
      aria-hidden
      className={`absolute inset-0 ${along === "x" ? "origin-left" : "origin-top"}`}
      style={{ background: lineProgressFill(s.display.lineColor), transform: along === "x" ? `scaleX(${f})` : `scaleY(${f})`, transition: "transform 1s linear" }}
    />
  );
}
