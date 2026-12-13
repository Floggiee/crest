import "../styles/global.css";
import "../features/themes/themes.css";
import "../notch/pet/pet.css";
import { createRoot } from "react-dom/client";
import { MotionConfig } from "motion/react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { startLanguage } from "../i18n";
import { settings } from "../settings/store";
import { startThemes } from "../features/themes/store";
import type { Shared } from "../lib/bridge";
import { mirrorStores } from "./stores";
import { ClosedNotch } from "./ClosedNotch";
import { mirrorReader, type MirrorData, type MirrorView } from "./reader";

const root = createRoot(document.getElementById("root")!);
const windowHandle = getCurrentWebviewWindow();
const stores: Record<string, Shared> = mirrorStores;
const read = () => invoke<MirrorView>("mirror_view");
let epoch = 0;
let stream: Promise<() => void> | undefined;

async function show(visible: boolean) {
  const gen = ++epoch;
  if (stream) void stream.then(stop => stop());
  stream = undefined;
  if (!visible) {
    root.render(null);
    return;
  }
  const receive = mirrorReader((name, value) => {
    if (Object.hasOwn(stores, name)) stores[name].set(value);
  });
  stream = windowHandle.listen<MirrorData>("mirror://data", e => {
    if (epoch === gen) receive(e.payload);
  });
  await stream;
  if (epoch !== gen) return;
  const view = await read();
  if (epoch !== gen) return;
  if (!view.visible) return show(false);
  receive(view.data);
  root.render(<MotionConfig reducedMotion="user"><ClosedNotch /></MotionConfig>);
}

async function refresh() {
  const gen = epoch;
  const view = await read();
  if (epoch === gen) await show(view.visible);
}

async function start() {
  startThemes();
  await startLanguage(settings);
  await windowHandle.listen<boolean>("mirror://visible", e => void show(e.payload));
  window.addEventListener("pageshow", refresh);
  document.addEventListener("visibilitychange", () => { if (!document.hidden) void refresh(); });
  await refresh();
}
void start();
