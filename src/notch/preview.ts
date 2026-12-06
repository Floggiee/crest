import type { Edge } from "./edge.ts";
import type { NotchStatus } from "./useNotchState.ts";

/** What the idle line shows while the pointer is on it (Settings → Display, On hover, #162): it grows a little, or the notch or the capsule. */
export type LinePeek = "line" | "notch" | "capsule";

/**
 * The closed shape the idle line turns into while the pointer is on it, null for the line's own nudge: the chosen preview, while peeking,
 * on the top edge (a line on another edge peeks as before), and not while an urgent notice already opened it into the notch. The preview
 * shows the closed row; a click, or the hover delay with Open on Hover, opens the panel from it.
 */
export function linePreview(idleLine: boolean, alert: boolean, status: NotchStatus, choice: LinePeek, edge: Edge): "notch" | "capsule" | null {
  return idleLine && !alert && status === "peek" && choice !== "line" && edge === "top" ? choice : null;
}
