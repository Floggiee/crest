import { useId, useLayoutEffect, useRef, useState } from "react";
import { motion, useReducedMotion } from "motion/react";
import { springs } from "../../../design/motion";
import { t } from "../../../i18n";
import { isNative } from "../../../platform/native";
import { taskbar } from "../../../platform/services";
import { desktops, desktopWidth } from "../desktops";
import { Label, type ItemProps } from "./Item";
import { useBarEdge } from "./barEdge";

export function DesktopDots({ item, dragged, say }: {
  item: Omit<ItemProps, "onClick" | "children">;
  dragged: (e: { detail: number }) => boolean;
  say: (text: string, failed: boolean) => void;
}) {
  const state = desktops.use();
  const pillId = useId();
  const reduced = useReducedMotion();
  const [pending, setPending] = useState(false);
  const strip = useRef<HTMLDivElement>(null);
  const [hovered, setHovered] = useState<string | null>(null);
  const [focused, setFocused] = useState<string | null>(null);
  const [labelX, setLabelX] = useState<number | null>(null);
  const edge = useBarEdge();
  const hint = hovered ?? focused;
  const updateLabel = () => {
    const list = strip.current;
    const dot = list && Array.from(list.querySelectorAll<HTMLButtonElement>("[data-desktop]")).find((dot) => dot.dataset.desktop === hint);
    if (!list || !dot) return setLabelX(null);
    const x = dot.offsetLeft - list.scrollLeft + dot.offsetWidth / 2;
    setLabelX(x >= 0 && x <= list.clientWidth ? list.offsetLeft + x : null);
  };
  useLayoutEffect(() => {
    const list = strip.current;
    const active = list?.querySelector<HTMLButtonElement>('[aria-current="true"]');
    if (list && active && list.scrollWidth > list.clientWidth) {
      list.scrollLeft = active.offsetLeft - list.clientWidth / 2 + active.offsetWidth / 2;
    }
  }, [state?.current, state?.items.length]);
  useLayoutEffect(updateLabel, [hint, state?.current, state?.items.length]);
  if (!state || state.items.length < 2) return null;

  const select = async (id: string) => {
    if (id === state.current || pending) return;
    if (!isNative) {
      desktops.set({ ...state, current: id });
      return;
    }
    setPending(true);
    try {
      await taskbar.switchDesktop(id);
    } catch {
      say(t("Desktop konnte nicht gewechselt werden"), true);
    } finally {
      setPending(false);
    }
  };
  const labelIndex = state.items.findIndex((desktop) => desktop.id === hint);
  const label = labelIndex < 0 ? null : state.items[labelIndex]?.name ?? t("Desktop {n}", { n: labelIndex + 1 });
  return (
    <div
      data-kind={item.kind}
      data-tile={item.tile ? "" : undefined}
      className="relative flex shrink-0 items-center justify-center px-2"
      style={{ width: desktopWidth(state.items.length), background: item.tile?.background, borderRadius: item.tile?.radius }}
    >
      <motion.div
        ref={strip}
        layoutScroll={!reduced}
        role="group"
        aria-label={t("Virtuelle Desktops")}
        aria-busy={pending}
        onScroll={updateLabel}
        className="relative flex min-w-0 items-center overflow-x-auto rounded-full bg-fill-2 [scrollbar-width:none]"
      >
        {state.items.map((desktop, index) => {
          const current = desktop.id === state.current;
          const name = desktop.name ?? t("Desktop {n}", { n: index + 1 });
          return (
            <motion.button
              key={desktop.id}
              layout={reduced ? false : "position"}
              layoutDependency={state}
              transition={{ layout: springs.snappy }}
              type="button"
              aria-current={current || undefined}
              aria-label={name}
              data-desktop={desktop.id}
              onPointerEnter={(event) => {
                item.onEnter(event);
                setHovered(desktop.id);
              }}
              onPointerLeave={() => {
                item.onLeave();
                setHovered((value) => value === desktop.id ? null : value);
              }}
              onFocus={(event) => {
                if (event.currentTarget.matches(":focus-visible")) setFocused(desktop.id);
              }}
              onBlur={() => setFocused(null)}
              onPointerDown={item.onPointerDown}
              onContextMenu={item.onContextMenu}
              onClick={(e) => { if (!dragged(e)) void select(desktop.id); }}
              className={`grid h-7 shrink-0 place-items-center rounded-full hover:bg-fill-3 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent ${current ? "w-[42px]" : "w-7"}`}
            >
              {current ? (
                <motion.span
                  aria-hidden
                  layoutId={reduced ? undefined : pillId}
                  layoutDependency={state}
                  transition={{ layout: springs.glide }}
                  className="h-1.5 w-5 rounded-full bg-accent material:bg-primary"
                />
              ) : <span aria-hidden className="h-1.5 w-1.5 rounded-full bg-label-3" />}
            </motion.button>
          );
        })}
      </motion.div>
      <span aria-hidden className="pointer-events-none absolute inset-y-0 w-0" style={{ left: labelX ?? "50%" }}>
        <Label text={item.label === undefined && labelX !== null ? label : item.label ?? null} failed={item.failed} edge={edge} rise={0} />
      </span>
    </div>
  );
}
