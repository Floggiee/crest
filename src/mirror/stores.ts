import { createStore } from "../lib/store";
import { update } from "../lib/update";
import { rowData } from "../notch/row/rowData";
import { focusMode } from "../notch/focus";
import { mirrorArtwork, mirrorTrack } from "../platform/media";
import { discordState } from "../features/discord/store";
import { privacy, snoozed } from "../features/privacy/store";
import { usage } from "../features/usage/store";
import { downloads, finishedDownload } from "../features/downloads/store";
import { scriptParts, popping, asks } from "../features/notices/store";
import { awake } from "../features/overview/store";
import { statusAlert } from "../features/status/store";
import { recording, saved } from "../features/capture/store";
import { calendarDue } from "../features/calendar/store";
import { waterDue } from "../features/water/store";
import { breakShown } from "../features/breaks/store";
import { ringing } from "../features/timer/store";
import { dueTasks } from "../features/todos/store";
import { petCpu } from "../notch/pet/Nest";
import type { Edge } from "../notch/edge";

export interface MirrorLayout {
  edge: Edge;
  span: number;
  along: number;
  top: number;
  bridged: boolean;
}
export const layout = createStore<MirrorLayout | null>(null);
export const mirrorStores = {
  rowData, mirrorTrack, mirrorArtwork, privacy, snoozed, discordState, usage, downloads, finishedDownload,
  scriptParts, awake, statusAlert, recording, saved, calendarDue, waterDue, breakShown, ringing, dueTasks,
  popping, asks, focusMode, update, petCpu, layout,
};
