import { useEffect, useState } from "react";
import { liveFrame } from "../../../notch/glass/live";
import { setMemoryLow } from "../../../platform/native";
import { taskbar } from "../../../platform/services";
import { BAR_REST_MS, barRests, type BarUse } from "../rest";

/**
 * Unused for a while, the bar lets WebView2 trim its memory, back to normal as the pointer comes (rest.ts). A component of its own: the
 * pointer's coming and going redraws only it, never the bar.
 */
export function BarRest(use: Omit<BarUse, "hovered" | "live">) {
  const [hovered, setHovered] = useState(false);
  useEffect(() => taskbar.onHover(setHovered), []);
  const [summoned, setSummoned] = useState(false);
  useEffect(() => taskbar.onSummon(setSummoned), []);
  const live = liveFrame.use();
  const rests = !summoned && barRests({ ...use, hovered, live });
  useEffect(() => {
    if (!rests) return setMemoryLow(false);
    const id = window.setTimeout(() => setMemoryLow(true), BAR_REST_MS);
    return () => window.clearTimeout(id);
  }, [rests]);
  return null;
}
