import { createStore } from "../../lib/store";
import { isNative } from "../../platform/native";
import { taskbar, type VirtualDesktops } from "../../platform/services";

export const desktops = createStore<VirtualDesktops | null>(null);

export function startDesktops(): () => void {
  if (!isNative) {
    const ids = ["1", "2", "3"];
    desktops.set({ items: ids.map((id) => ({ id, name: null })), current: "1" });
    return () => {};
  }
  let live = true;
  let fresh = false;
  const off = taskbar.onDesktops((state) => {
    if (!live) return;
    fresh = true;
    desktops.set(state);
  }, () => {
    if (live) void taskbar.desktops().then((state) => {
      if (live && !fresh) desktops.set(state);
    }, () => {});
  });
  return () => { live = false; off(); };
}

export const desktopWidth = (count: number) => count < 2 ? 0 : 20 + 28 * Math.min(count, 8);
