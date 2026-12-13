import { useMemo, useSyncExternalStore } from "react";
import { isNative } from "../native";
import { createMockMedia } from "./mock";
import { createNativeMedia } from "./native";
import type { MediaSource, NowPlaying } from "./types";
import { createStore } from "../../lib/store";
import { isMirrorWindow } from "../../lib/windowKind";

export type { NowPlaying, RepeatMode, SourceInfo } from "./types";
export { livePosition } from "./types";

// In the app: Windows media (GSMTC). In the browser: sample data for design work.
export const media: MediaSource = isNative ? createNativeMedia() : createMockMedia();

// The artwork can exceed the rest of the track by several orders of magnitude.
// Share it only when it changes. Track samples use a timestamp common to all pages.
export const mirrorArtwork = createStore<string | null>(null);
export const mirrorTrack = createStore<Omit<NowPlaying, "artwork"> | null>(null);
function useMirrorTrack() {
  const song = mirrorTrack.use(), artwork = mirrorArtwork.use();
  return useMemo(() => song && { ...song, artwork, updatedAt: song.updatedAt - performance.timeOrigin }, [song, artwork]);
}

export const useNowPlaying = isMirrorWindow ? useMirrorTrack : function usePlayerTrack() {
  return useSyncExternalStore(media.subscribe, media.get);
};
