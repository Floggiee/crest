import { useLayoutEffect, useState } from "react";
import { capsuleY, hasBridge } from "../../notch/capsule";
import { dockLine, edgeOf, shownStyle } from "../../notch/drag";
import { HEADER_HEIGHT } from "../../notch/geometry";
import { monitor, monitorMetrics } from "../../notch/monitor";
import { nav, navigate } from "../../notch/nav";
import { findTab } from "../../notch/tabs";
import { ToolSection } from "../../notch/ToolSection";
import { notchOpen } from "../../notch/useNotchState";
import { viewMetrics } from "../../notch/viewZoom";
import { settings } from "../../settings/store";
import { LauncherView } from "../launcher/LauncherView";
import { SEARCH_LINE_H } from "../overview/SearchLine";
import { OverviewView } from "../overview/OverviewView";
import { SearchPanel } from "../taskbar/window/SearchPanel";
import { toolPanelSize } from "../taskbar/panelModel";
import { useToolSize } from "../window/panel";
import { toPageCss } from "../window/panelSize";
import { fitStartLayout, START_NOTCH_CHROME, startRoom } from "./layout";
import { startSize } from "./store";

const HEADER = HEADER_HEIGHT + 4;

export function StartView({ onClose }: { onClose?: () => void } = {}) {
  const { behavior, closedSize, display, dock, launcher, productivity } = settings.use();
  monitor.use();
  viewMetrics.use();
  const overview = findTab("overview")!;
  const apps = findTab("launcher")!;
  const overviewSize = useToolSize(overview.id, overview.size);
  const launcherSize = useToolSize(apps.id, apps.size);
  const [overviewExtra, setOverviewExtra] = useState(0);
  const [pickerHeight, setPickerHeight] = useState<number>();
  const metrics = monitorMetrics();
  const style = shownStyle();
  const edge = edgeOf(style, dock);
  const capY = capsuleY(toPageCss(display.y, behavior.scale), closedSize.capsuleHeight, metrics.height);
  const line = style === "capsule" && !hasBridge(style, capY, metrics.workTop) ? metrics.workTop : dockLine(dock, style, metrics);
  const overviewNatural = toolPanelSize({
    w: overviewSize.w,
    h: overviewSize.h + overviewExtra - (productivity.search === "off" ? 0 : SEARCH_LINE_H),
  });
  const layout = fitStartLayout(overviewNatural, toolPanelSize(launcherSize), {
    count: launcher.favorites?.length ?? 0,
    iconSize: launcher.iconSize,
    names: launcher.names,
    offer: !launcher.hotkeys && launcher.hotkeyOffer,
  }, startRoom(metrics, edge, line), 1, pickerHeight);
  const { w, h } = layout.size;
  useLayoutEffect(() => {
    if (nav.get().tabId === "start" && notchOpen.get()) startSize.set({ w, h: h + START_NOTCH_CHROME });
  }, [w, h]);
  useLayoutEffect(() => () => startSize.set(null), []);

  const close = () => {
    if (nav.get().tabId === "start" && notchOpen.get()) onClose?.();
  };
  return (
    <SearchPanel onClose={close} onTool={(id) => {
      if (nav.get().tabId === "start" && notchOpen.get()) navigate(id);
    }} home={{
      columns: layout.columns,
      overview: (
        <ToolSection tab={overview} id="start-overview-title" height={layout.overviewHeight} className="min-h-0 shrink-0"
          scrolls={layout.overviewHeight < overviewNatural.h} bodyMinHeight={overviewNatural.h - HEADER}>
          <OverviewView showSearch={false} onExtraHeight={setOverviewExtra} />
        </ToolSection>
      ),
      launcher: (
        <ToolSection tab={apps} id="start-launcher-title" height={layout.launcherHeight} className="min-h-0 shrink-0">
          <LauncherView onLaunch={close} gridHeight={layout.gridHeight} onPickerHeight={setPickerHeight} />
        </ToolSection>
      ),
    }} />
  );
}
