import { lazy, Suspense, useEffect, useLayoutEffect, useState, type ReactNode } from "react";
import { AnimatePresence, motion } from "motion/react";
import { content } from "../../../design/motion";
import { t } from "../../../i18n";
import { createStore } from "../../../lib/store";
import { HEADER_HEIGHT } from "../../../notch/geometry";
import { SlotScope, ToolScope, activeTool, headerSlot } from "../../../notch/header";
import { sizeExtra, sizeOverride } from "../../../notch/size";
import { taskbar } from "../../../platform/services";
import { settings } from "../../../settings/store";
import { ResizeHandles, useToolSize } from "../../window/panel";
import { CLOCK_CALENDAR, fitShellPanel, TOOL_FALLBACK, toolPanelSize } from "../panelModel";
import type { Size } from "../../window/panelSize";
import { closePanel, panel } from "../panel";
import { LauncherView } from "../../launcher/LauncherView";
import { SearchPanel } from "./SearchPanel";
import { useBarEdge } from "./barEdge";
import { CoverBackdrop, coverBackdrop } from "../../now-playing/CoverBackdrop";
import { inkTheme } from "../../themes/store";
import { SEARCH_LINE_H } from "../../overview/SearchLine";

type Tabs = typeof import("../../../notch/tabs");
type NotchTab = import("../../../notch/tabs").NotchTab;

/** The notch's tool registry once it has loaded, kept for the page's life. */
const registry = createStore<Tabs | null>(null);
let loading: Promise<void> | null = null;

/**
 * The notch's tool registry (src/notch/tabs.ts), imported the first time `load` is true. It pulls in the code of every tool, which
 * the bar's page leaves alone until a tool opens in its panel.
 */
export function useTabs(load: boolean): Tabs | null {
  const tabs = registry.use();
  useEffect(() => {
    if (load) loading ??= import("../../../notch/tabs").then(registry.set);
  }, [load]);
  return tabs;
}

/** The title's id, which names the panel for screen readers while it shows a tool. */
export const TOOL_TITLE_ID = "bar-panel-tool-title";

/**
 * A notch tool in the bar's panel, a second copy of the one in the notch: the notch's header without its pin, since the panel always
 * closes on a click outside, and the tool's view without the tool bar. A switch to another tool keeps the header, whose slot takes
 * the new tool's own buttons (HeaderActions), and crossfades the title and the view as the notch does. A cover a tool asks for
 * (CoverBackdrop) lies behind the header and the view, as behind the notch's panel.
 */
export function ToolPanel({ tool, resizable }: { tool: string; resizable?: boolean }) {
  const tab = useTabs(true)?.findTab(tool);
  const id = tab?.id;
  // Resizable as in the notch, from the sides the bar leaves free; not while the tool asks for a size of its own (sizeOverride).
  const size = useToolSize(id ?? "", tab?.size ?? TOOL_FALLBACK);
  const edges = settings.use().behavior.resizeEdges;
  const override = sizeOverride.use();
  const grips = edges && override?.tabId !== id;
  const edge = useBarEdge();
  const backdrop = coverBackdrop.use() !== null;
  const ink = inkTheme.use();
  // The header's buttons follow the tool on screen (header.tsx).
  useLayoutEffect(() => {
    if (id) activeTool.set(id);
  }, [id]);
  if (!tab) return null;
  return (
    // Its own stacking context, so the cover below the content stays above the panel's shape. While the cover shows, the panel takes
    // the closed notch's ink, as the notch's does, read as a store so a change of theme redraws it.
    <div className="relative isolate flex h-full flex-col" style={backdrop ? ink.vars : undefined}>
      {/* The bar's panel has no glass: the cover is drawn whole. */}
      <CoverBackdrop glass={false} />
      {resizable && grips && <ResizeHandles id={tab.id} def={tab.size} size={size} shownW={size.w} from={edge} />}
      {/* The title's colour is body's, worked out from the theme's label: set again here so the cover's ink reaches it. */}
      <div className="flex shrink-0 items-center justify-between gap-3 ps-5 pe-3" style={{ height: HEADER_HEIGHT + 4, color: "var(--color-label)" }}>
        <div id={TOOL_TITLE_ID} className="relative min-w-0 flex-1">
          {/* The notch's title also blurs as it changes; the bar animates opacity and transforms only. */}
          <AnimatePresence mode="popLayout" initial={false}>
            <motion.h2
              key={tab.id}
              className="truncate text-title font-semibold"
              initial={{ opacity: 0 }}
              animate={{ opacity: 1, transition: content.enter }}
              exit={{ opacity: 0, transition: content.exit }}
            >
              {t(tab.label)}
            </motion.h2>
          </AnimatePresence>
        </div>
        {/* Tools render here via <HeaderActions> (header.tsx). The grid stacks old and new during a switch. */}
        <div ref={headerSlot.set} className="grid" />
      </div>
      <div className="relative min-h-0 flex-1 overflow-clip">
        <AnimatePresence mode="popLayout" initial={false}>
          <motion.div
            key={tab.id}
            className="absolute inset-0"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1, transition: content.enter }}
            exit={{ opacity: 0, transition: content.exit }}
          >
            <ToolScope.Provider value={tab.id}>
              <tab.View />
            </ToolScope.Provider>
          </motion.div>
        </AnimatePresence>
      </div>
    </div>
  );
}

/** The ids of the clock panel's two titles, which name it for screen readers. */
export const CLOCK_TITLE_IDS = "bar-panel-notices-title bar-panel-calendar-title";
const ShellOverview = lazy(() => import("../../overview/OverviewView").then(({ OverviewView }) => ({ default: OverviewView })));

export function useShellPanelSections(load: boolean, room: Size, zoom: number) {
  const tabs = useTabs(load);
  const overview = tabs?.findTab("overview");
  const launcher = tabs?.findTab("launcher");
  const override = sizeOverride.use();
  const extra = sizeExtra.use();
  // The tabs' default sizes are derived from settings and can change while the panel is open.
  const { launcher: { favorites, iconSize, names, hotkeys, hotkeyOffer }, productivity: { search } } = settings.use();
  const overviewSize = useToolSize("overview", overview?.size ?? TOOL_FALLBACK);
  const launcherSize = useToolSize("launcher", launcher?.size ?? { w: 520, h: 210 });
  if (!load) return null;
  const overviewNatural = toolPanelSize(override?.tabId === "overview" ? override : {
    ...overviewSize, h: overviewSize.h + (extra?.tabId === "overview" ? extra.h : 0),
  });
  // Start already has its own search field, so its Overview omits the tool's search row.
  const overviewHeight = overviewNatural.h - (overview && search !== "off" ? SEARCH_LINE_H : 0);
  const pickerHeight = override?.tabId === "launcher" ? toolPanelSize(override).h : undefined;
  const grid = { count: favorites?.length ?? 0, iconSize, names, offer: !hotkeys && hotkeyOffer };
  const layout = fitShellPanel({ w: overviewSize.w, h: overviewHeight }, toolPanelSize(launcherSize), grid, room, zoom, pickerHeight);
  return { overview, launcher, overviewNaturalHeight: overviewHeight, ...layout };
}

export function ShellPanel({ sections, focusSearch, token }: { sections: NonNullable<ReturnType<typeof useShellPanelSections>>; focusSearch: boolean; token: number }) {
  const { overview, launcher, overviewHeight, overviewNaturalHeight, launcherHeight, gridHeight, columns } = sections;
  useEffect(() => () => {
    const current = panel.get()?.content;
    // Strict Mode also runs effect cleanup while the menu is still mounted.
    if (token && !(current?.kind === "shell" && current.token === token)) void taskbar.finishStartPanel(token).catch(() => {});
  }, [token]);
  return (
    <SearchPanel autoFocus={focusSearch} home={{
      columns,
      overview: overview && (
        <Half tab={overview} id="bar-panel-overview-title" height={overviewHeight} className="min-h-0 shrink-0"
          scrolls={overviewHeight < overviewNaturalHeight} bodyMinHeight={overviewNaturalHeight - HEADER_HEIGHT - 4}>
          <Suspense fallback={null}><ShellOverview showSearch={false} /></Suspense>
        </Half>
      ),
      launcher: launcher && (
        <Half tab={launcher} id="bar-panel-launcher-title" height={launcherHeight} className="min-h-0 shrink-0">
          <LauncherView onLaunch={closePanel} gridHeight={gridHeight} />
        </Half>
      ),
    }} />
  );
}

/**
 * The main bar's clock's panel: Crest's Notices over its Calendar, the order Windows 11 has, each with its own title and header
 * buttons (SlotScope). The Calendar keeps its own panel's height, which its month needs; the Notices take what is left and scroll.
 */
export function ClockPanel() {
  const tabs = useTabs(true);
  const notices = tabs?.findTab("notices");
  const calendar = tabs?.findTab("calendar");
  if (!notices || !calendar) return null;
  return (
    <div className="flex h-full flex-col">
      <Half tab={notices} id="bar-panel-notices-title" className="min-h-0 flex-1" scrolls />
      <Half tab={calendar} id="bar-panel-calendar-title" className="shrink-0" height={CLOCK_CALENDAR.h} />
    </div>
  );
}

/**
 * One half of the clock's panel: ToolPanel's header and body, with a header slot of its own. A half that `scrolls` can get shorter
 * than its view's empty state (CLOCK_NOTICES_MIN), which then scrolls instead of losing its top and its button.
 */
function Half({ tab, id, className, height, scrolls, bodyMinHeight, children }: { tab: NotchTab; id: string; className: string; height?: number; scrolls?: boolean; bodyMinHeight?: number; children?: ReactNode }) {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  return (
    <div className={`flex flex-col ${className}`} style={{ height }}>
      <div className="flex shrink-0 items-center justify-between gap-3 ps-5 pe-3" style={{ height: HEADER_HEIGHT + 4 }}>
        <h2 id={id} className="min-w-0 flex-1 truncate text-title font-semibold">
          {t(tab.label)}
        </h2>
        <div ref={setSlot} className="grid" />
      </div>
      <div className={`relative min-h-0 flex-1 ${scrolls ? "overflow-y-auto [scrollbar-width:none]" : "overflow-clip"}`}>
        <div className="absolute inset-0" style={{ minHeight: bodyMinHeight }}>
          <SlotScope.Provider value={slot}>
            <ToolScope.Provider value={tab.id}>
              {children ?? <tab.View />}
            </ToolScope.Provider>
          </SlotScope.Provider>
        </div>
      </div>
    </div>
  );
}
