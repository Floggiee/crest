import { useEffect, useLayoutEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { display } from "../platform/services";
import { media, mirrorArtwork, mirrorTrack } from "../platform/media";
import { petCpu } from "./pet/Nest";
import { layout, mirrorStores, type MirrorLayout } from "../mirror/stores";
import { system } from "../features/system/store";
import { settings } from "../settings/store";

function publishWhileVisible() {
  const sendTrack = () => {
    const np = media.get();
    if (!np) {
      mirrorTrack.set(null);
      mirrorArtwork.set(null);
      return;
    }
    const { artwork, ...track } = np;
    if (mirrorArtwork.get() !== artwork) mirrorArtwork.set(artwork);
    mirrorTrack.set({ ...track, updatedAt: track.updatedAt + performance.timeOrigin });
  };
  const sendCpu = () => {
    const cpu = settings.get().closed.pet.id ? system.get().stats?.cpu ?? 0 : 0;
    if (petCpu.get() !== cpu) petCpu.set(cpu);
  };
  sendTrack();
  sendCpu();
  const off = [media.subscribe(sendTrack), system.subscribe(sendCpu), settings.subscribe(sendCpu)];
  // Coalesce synchronous changes. Keep at most one IPC in flight so a slow webview
  // cannot reorder deltas or accumulate obsolete readings during a game.
  let pending: Record<string, unknown> = {}, busy = false, active = true;
  async function flush() {
    if (!active || busy || !Object.keys(pending).length) return;
    const values = pending;
    pending = {};
    busy = true;
    try {
      await invoke("mirror_publish", { values });
    } finally {
      busy = false;
      if (active && Object.keys(pending).length) queueMicrotask(flush);
    }
  }
  for (const [name, store] of Object.entries(mirrorStores)) {
    pending[name] = store.get();
    off.push(store.subscribe(() => {
      pending[name] = store.get();
      queueMicrotask(flush);
    }));
  }
  void flush();
  return () => { active = false; off.forEach(f => f()); };
}

export function useMirrorSources(enabled: boolean, placement: MirrorLayout) {
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    if (!enabled) return;
    let live = true, received = false;
    const off = display.onMirrorActive(active => {
      received = true;
      if (live) setVisible(active);
    });
    void off.then(() => display.mirrorActive()).then(active => {
      if (live && !received) setVisible(active);
    });
    return () => {
      live = false;
      setVisible(false);
      void off.then(f => f());
    };
  }, [enabled]);
  const { edge, span, along, top, bridged } = placement;
  useLayoutEffect(() => {
    if (enabled && visible) layout.set({ edge, span, along, top, bridged });
  }, [enabled, visible, edge, span, along, top, bridged]);
  useEffect(() => enabled && visible ? publishWhileVisible() : undefined, [enabled, visible]);
  return enabled && visible;
}
