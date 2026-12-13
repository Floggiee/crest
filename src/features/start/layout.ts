import { DOCK_HEIGHT, HEADER_HEIGHT } from "../../notch/geometry.ts";
import type { Edge } from "../../notch/edge.ts";
import type { Metrics } from "../../notch/follow.ts";
import type { Size } from "../window/panelSize.ts";
import { LAUNCHER_GRID, launcherCell, type LauncherIconSize } from "../launcher/apps.ts";

export const START_HOME = { padding: 12, rowGap: 8, columnGap: 12, searchHeight: 52 } as const;
const START_SECTION_HEADER = HEADER_HEIGHT + 4;
export const START_NOTCH_CHROME = START_SECTION_HEADER + DOCK_HEIGHT;
const MARGIN = 20;
type LauncherGrid = { count: number; iconSize: LauncherIconSize; names: boolean; offer: boolean };

/** CSS pixels available for Start's body, measured inwards from the notch's edge. */
export function startRoom(metrics: Metrics, edge: Edge, line: number): Size {
  const { workLeft, workWidth, workTop, workHeight } = metrics;
  const right = workLeft + workWidth;
  const bottom = workTop + workHeight;
  return {
    w: (edge === "right" ? line - workLeft : edge === "left" ? right - line : workWidth) - 2 * MARGIN,
    h: (edge === "bottom" ? line - workTop : edge === "top" ? bottom - line : workHeight) - START_NOTCH_CHROME - MARGIN,
  };
}

function startGrid(width: number, grid: LauncherGrid | null) {
  if (!grid?.count) return null;
  const { inset, top, bottom, gap, maxStartRows, footer, offer } = LAUNCHER_GRID;
  const cell = launcherCell(grid.iconSize, grid.names);
  const columns = Math.max(1, Math.floor((width - 2 * inset + gap) / (cell.width + gap)));
  const rows = Math.min(maxStartRows, Math.ceil((grid.count + 1) / columns));
  const chrome = START_SECTION_HEADER + top + bottom + (grid.offer ? offer : footer);
  const fullHeight = rows * (cell.height + gap) - gap;
  return { chrome, rows, fullHeight, pitch: cell.height + gap, gap };
}

/** Grow the stacked Start panel first. When space is tight, give Launcher its full rows before Overview. */
export function fitStartLayout(
  overview: Size,
  launcher: Size,
  grid: LauncherGrid | null,
  room: Size,
  zoom: number,
  pickerHeight?: number,
) {
  const { padding, rowGap, columnGap, searchHeight } = START_HOME;
  const maxWidth = Math.max(0, Math.floor(room.w / zoom));
  const maxHeight = Math.max(0, Math.floor(room.h / zoom));
  const stackedWidth = Math.min(maxWidth, Math.max(overview.w, launcher.w));
  const stackedChrome = 2 * padding + 2 * rowGap + searchHeight;
  const stackedGrid = startGrid(stackedWidth, grid);
  const stackedLauncher = stackedGrid ? stackedGrid.chrome + stackedGrid.fullHeight : launcher.h;
  const splitWidth = overview.w + columnGap + launcher.w;
  const columns = splitWidth <= maxWidth && stackedChrome + overview.h + stackedLauncher > maxHeight
    ? { overview: overview.w, launcher: launcher.w }
    : null;
  const chrome = columns ? stackedChrome - rowGap : stackedChrome;
  const available = Math.max(0, maxHeight - chrome);
  const gridFit = columns ? startGrid(launcher.w, grid) : stackedGrid;
  const gridPreferred = gridFit ? gridFit.chrome + gridFit.fullHeight : launcher.h;
  const preferred = pickerHeight ?? Math.max(launcher.h, gridPreferred);

  // On a narrow display, keep Overview's title and room to scroll its controls. The launcher can use the rest.
  const normalOverviewMinimum = START_SECTION_HEADER + 44;
  const overviewWithFullGrid = available - gridPreferred;
  const overviewMinimum = columns ? 0 : Math.min(overview.h, normalOverviewMinimum,
    gridFit && pickerHeight === undefined && overviewWithFullGrid >= START_SECTION_HEADER + 20 ? overviewWithFullGrid : normalOverviewMinimum);
  const launcherRoom = Math.max(0, available - overviewMinimum);
  let launcherHeight = Math.min(launcherRoom, pickerHeight !== undefined || columns ? preferred
    : Math.max(gridPreferred, Math.min(preferred, available - overview.h)));

  let gridHeight: number | undefined;
  if (pickerHeight === undefined && gridFit) {
    const body = Math.max(0, launcherHeight - gridFit.chrome);
    const rows = Math.min(gridFit.rows, Math.floor((body + gridFit.gap) / gridFit.pitch));
    gridHeight = rows > 0 ? rows * gridFit.pitch - gridFit.gap : body;
    if (rows > 0 && rows < gridFit.rows) launcherHeight = gridFit.chrome + gridHeight;
  }
  const overviewHeight = Math.min(overview.h, columns ? available : Math.max(0, available - launcherHeight));
  const bodyHeight = columns ? Math.max(overviewHeight, launcherHeight) : overviewHeight + launcherHeight;
  return {
    size: { w: columns ? splitWidth : stackedWidth, h: Math.min(maxHeight, chrome + bodyHeight) },
    columns, overviewHeight, launcherHeight, gridHeight,
  };
}
