export const SAMPLE_MS = 50;
export const MOTION_STYLES = ["transform", "opacity", "filter", "stroke-dashoffset"] as const;
export type MotionStyles = [string, string, string, string];
export type MotionSamples = Record<string, MotionStyles>;

export interface MirrorMotion {
  revision: number;
  sequence: number;
  samples: MotionSamples;
}

export interface MirrorPicture {
  revision: number;
  sequence: number;
  html: string;
  root: string;
  theme: string;
  design: string;
  lang: string;
  dir: string;
  still: boolean;
  imageRevision: number;
  images: string[] | null;
  motion: MotionSamples;
}

export interface MirrorView { picture: MirrorPicture; visible: boolean }

export function changedSample(before: MotionStyles | undefined, after: MotionStyles): boolean {
  return before ? after.some((value, i) => value !== before[i]) : after.some(Boolean);
}
