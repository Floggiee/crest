import { createStore } from "../../lib/store";
import { isNative } from "../../platform/native";
import { taskbar, type InputLang } from "../../platform/services";

/** In the bar's window: the input language Rust last sent, null where Windows shows none either: one keyboard layout, not Chinese, Japanese or Korean (taskbar/input.rs). */
export const inputLang = createStore<InputLang | null>(null);
export const inputCycles = createStore<number[]>([]);

/**
 * Follows the input language while the bar draws its button; returns the stop. Not in the browser, where the dev sample stands in
 * (dev/barSample.ts).
 */
export function startInput(): () => void {
  if (!isNative) return () => {};
  let live = true;
  let fresh = false;
  const off = taskbar.onInput((lang) => {
    if (!live) return;
    fresh = true;
    inputLang.set(lang);
  }, () => {
    if (live) void taskbar.input().then((lang) => {
      if (live && !fresh) inputLang.set(lang);
    }, () => {});
  });
  return () => { live = false; off(); };
}
