import { useLayoutEffect } from "react";
import { createStore } from "../../lib/store";
import { useGamingLive } from "../../features/system/gaming";
import { useLyricLine } from "../../features/now-playing/lyrics";
import { settings } from "../../settings/store";
import { isMac } from "../../platform/native";
import { useNowPlaying } from "../../platform/media";
import { useLowestBattery } from "./parts/BtPart";
import { useDayData, useScreenSummary } from "./parts/ScreenTimePart";
import { useGithubToday } from "./parts/GithubPart";
import { useLeetcodeToday } from "./parts/LeetcodePart";
import { useNextEvent } from "./parts/NextEventPart";
import { useReadings } from "./parts/Readings";
import { useWeatherNow } from "./parts/WeatherPart";
import { useRowVisible } from "./visibility";

function useRowData(column: boolean) {
  const { closed, music } = settings.use();
  const np = useNowPlaying();
  const next = useNextEvent();
  return {
    readings: useReadings(closed, useGamingLive()),
    gh: useGithubToday(), lc: useLeetcodeToday(),
    next: !column && closed.parts.calendar && next ? { text: next.text, color: next.color } : null,
    weather: useWeatherNow(closed.parts.weather),
    battery: useLowestBattery(closed.parts.bluetooth && !isMac),
    screen: useScreenSummary(!column && closed.parts.screentime),
    day: useDayData(!column && closed.parts.timeline),
    lyric: useLyricLine(np, !column && ((closed.parts.title && music.titleLyrics) || music.notchLyrics),
      { roman: music.closedRoman === true, translation: music.closedTranslation === true }),
  };
}

export const rowData = createStore<ReturnType<typeof useRowData>>({
  readings: [], gh: null, lc: null, next: null, weather: null, battery: null, screen: null, day: null, lyric: null,
});

/** One set of readers for every closed row, including when only other monitors show it. */
export function RowSources({ column }: { column: boolean }) {
  useRowVisible();
  const data = useRowData(column);
  const key = JSON.stringify(data);
  useLayoutEffect(() => rowData.set(data), [key]);
  return null;
}
