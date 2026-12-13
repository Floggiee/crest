import { useLayoutEffect, useRef, useState } from "react";
import { useMotionValue, useTransform } from "motion/react";
import { invoke } from "@tauri-apps/api/core";
import { layout, type MirrorLayout } from "./stores";
import { language } from "../i18n";
import { settings } from "../settings/store";
import { springs } from "../design/motion";
import { useStill } from "../design/still";
import { useNowPlaying } from "../platform/media";
import { useClosedInk, useThemedAccent } from "../features/themes/store";
import { statusAlert } from "../features/status/store";
import { timer } from "../features/timer/store";
import { asks, popping } from "../features/notices/store";
import { dueTasks } from "../features/todos/store";
import { recording } from "../features/capture/store";
import { focusMode } from "../notch/focus";
import { focusLine } from "../notch/focusRules";
import { LineProgress } from "../notch/LineProgress";
import { NotchShape } from "../notch/NotchShape";
import { Nest } from "../notch/pet/Nest";
import { CompactRow } from "../notch/row/CompactRow";
import { CompactColumn } from "../notch/row/CompactColumn";
import { NoticeLayer } from "../notch/row/NoticeLayer";
import { PrivacyDots, usePrivacyDots } from "../features/privacy/PrivacyDots";
import { CARD_H, CARD_INSET } from "../notch/row/NoticeCard";
import { ROW, rowRoom, surfaceWidth } from "../notch/row/layout";
import { columnRoom, columnSurface } from "../notch/column";
import { across, frameCss, windowLine } from "../notch/edge";
import { closedGeometry, columnGeometry, lineGeometry } from "../notch/geometry";
import { contentScale, lineFill, sideLength } from "../notch/collapsed";
import { panelTop } from "../notch/capsule";
import { toPageCss } from "../features/window/panelSize";

export function ClosedNotch() {
  language.use();
  const placement = layout.use();
  return placement && <ClosedFace {...placement} />;
}

function ClosedFace({ edge, span, along, top, bridged }: MirrorLayout) {
  const { closedSize: sizes, display, behavior, closed } = settings.use();
  const focused = focusMode.use(), side = across(edge), style = display.idleStyle;
  const surface = style === "capsule" ? "capsule" : "notch";
  const height = surface === "capsule" ? sizes.capsuleHeight : sizes.notchHeight;
  const scale = contentScale(height);
  const rec = recording.use(), finished = timer.use().finished, due = dueTasks.use(), questions = asks.use();
  const urgent = rec.phase !== "idle" || finished || due.length > 0 || questions.length > 0;
  const status = statusAlert.use(), pop = popping.use();
  const row = !focused && style !== "line";
  const notices = row || (focused ? display.focusStyle !== "line" && urgent : urgent || !!status || !!pop);
  const thin = focused ? focusLine(display.focusStyle, style === "line", notices) : style === "line" && !notices;
  const [rowWidth, setRowWidth] = useState(0);
  const [column, setColumn] = useState({ width: 0, length: 0, notice: false });
  const [reported, setNotice] = useState<{ width: number; height: number; exact: boolean } | null>(null);
  const notice = !side && notices ? reported : null;
  const dots = usePrivacyDots();
  const inset = notice && notice.height >= CARD_H && !(row && dots.length) ? CARD_INSET[surface] : undefined;
  const width = notice?.exact ? surfaceWidth(surface, notice.width, 0, 1, span)
    : surfaceWidth(surface, notice?.width ?? (row ? rowWidth : 0), surface === "capsule" ? sizes.capsuleWidth : sizes.notchWidth, scale, span, inset);
  const shapeH = notice ? notice.exact ? notice.height : Math.max(height, notice.height * scale) : height;
  const col = columnSurface(notices ? column.length : 0, notices ? column.width : 0, scale, sideLength(sizes.notchWidth), span);
  const geometry = thin ? lineGeometry(Math.min(sizes.lineLength, span), sizes.lineThickness, sizes.lineTop > 0, false)
    : side ? columnGeometry(col.w, col.h, false) : closedGeometry(surface, width, shapeH);
  const offset = thin ? toPageCss(sizes.lineTop, behavior.scale) : notice ? panelTop(top, shapeH) : top;
  const y = useMotionValue(offset);
  useLayoutEffect(() => y.set(offset), [offset, y]);
  const nestTop = useTransform(y, v => v + 4);
  const song = useNowPlaying();
  const ink = useClosedInk(song?.accent), accent = useThemedAccent(song?.accent);
  const transition = useStill() ? { duration: 0 } : springs.morph;
  const hit = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = hit.current!;
    let pending = 0;
    const report = () => {
      const r = el.getBoundingClientRect();
      void invoke("mirror_hit_rect", { rect: { x: r.x, y: r.y, w: r.width, h: r.height } });
    };
    report();
    const settled = () => {
      window.clearTimeout(pending);
      pending = window.setTimeout(report, 50);
    };
    const observer = new ResizeObserver(settled);
    observer.observe(el);
    window.addEventListener("resize", settled);
    return () => { observer.disconnect(); window.clearTimeout(pending); window.removeEventListener("resize", settled); };
  }, [edge, along, offset, bridged]);
  const frame = frameCss(edge, windowLine(edge));
  return <div className="pointer-events-none fixed inset-x-0 top-0 flex justify-center" inert
    style={{ ["--accent" as string]: accent, opacity: focused && !thin ? 0.5 : 1,
      ...(frame && { right: "auto", width: along, transform: frame, transformOrigin: "0 0" }) }}>
    <div ref={hit} className={thin ? "relative px-1 pb-1" : "relative px-4"} style={bridged ? { paddingTop: offset } : { marginTop: offset }}>
      <NotchShape geometry={geometry} transition={transition} elevated={false} edge={edge} thin={thin}
        fill={thin ? lineFill(display.lineColor) : undefined} look="closed" top={y} hangs={bridged}>
        <div data-theme-ink dir="ltr" className="contents" style={ink}>
          <div className="absolute inset-0" style={{ transform: `scale(${scale})`, transformOrigin: side ? "50% 50%" : "50% 0" }}>
            {side ? notices && <CompactColumn parts={row} room={columnRoom(scale, span)} onSize={setColumn} />
              : row && <CompactRow covered={!!notice} room={rowRoom(surface, scale, span)} scale={scale} onWidth={setRowWidth} />}
            {!side && notices && <NoticeLayer max={rowRoom("notch", scale, span)} scale={scale} onSize={setNotice} urgentOnly={!row} />}
            {!thin && (focused || row && notice) && <PrivacyDots centered={side} beside={!focused && notice
              ? (notice.width / 2 + (surface === "capsule" ? ROW.insetCapsule : ROW.insetNotch) / 2) / (notice.exact ? scale : 1) : undefined} />}
          </div>
          {thin && !focused && <LineProgress along={side ? "y" : "x"} />}
        </div>
      </NotchShape>
    </div>
    {closed.pet.id && !thin && !focused && <Nest pet={{ ...closed.pet, id: closed.pet.id }} edge={edge} top={nestTop}
      shapeWidth={geometry.w} shapeTransition={transition} notice={!!notice || side && column.notice} hovered={false} />}
  </div>;
}
