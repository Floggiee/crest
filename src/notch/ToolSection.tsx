import { useState, type ReactNode } from "react";
import { t } from "../i18n";
import { HEADER_HEIGHT } from "./geometry";
import { SlotScope, ToolScope } from "./header";
import type { NotchTab } from "./tabs";

/**
 * A tool section with a header slot of its own. A section that `scrolls` can get shorter
 * than its view needs. Its content scrolls while the title and header buttons stay in view.
 */
export function ToolSection({ tab, id, className, height, scrolls, bodyMinHeight, children }: { tab: NotchTab; id: string; className: string; height?: number; scrolls?: boolean; bodyMinHeight?: number; children?: ReactNode }) {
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
