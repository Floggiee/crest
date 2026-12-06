/**
 * What a hover that opens the notch over a notice does: what a click on it would (NoticeCard `hoverOpen`), so What's new opens its
 * page with the notch set to open on hover too, not the tool open last. By the notice's open button, read from the point the
 * pointer came in (Notch.tsx).
 */
export const hoverOpens = new WeakMap<Element, () => void>();

/** Where the pointer came onto the closed notch: the row part's tool, a notice's hover open, and when. */
export type Pointed = { tool: string | null; notice: (() => void) | null; at: number };

/** What the open that follows does, within `freshMs` of the pointer coming in: a notice's own open first, then the row part's tool, which counts only with the hover-parts option. Pure. */
export function pointedOpen(p: Pointed, now: number, freshMs: number, hoverParts: boolean): { notice: () => void } | { tool: string } | null {
  if (now - p.at >= freshMs) return null;
  if (p.notice) return { notice: p.notice };
  return hoverParts && p.tool ? { tool: p.tool } : null;
}

/** The tool a click on the closed row opens: the clicked part's while `parts` is on (Settings, "A part opens its tool"); otherwise none,
 *  and the notch opens as Opens on says (#171). */
export function clickedPart(part: string | null, parts: boolean): string | null {
  return parts ? part : null;
}

/** The hover open of the notice under a point, if any. */
export function noticeAt(x: number, y: number): (() => void) | null {
  const button = document.elementsFromPoint(x, y).map((el) => el.closest("[data-notice-open]")).find((el) => el !== null);
  return (button && hoverOpens.get(button)) ?? null;
}
