/**
 * A time in the song, in whole seconds: m:ss, or h:mm:ss for a song (`duration`) an hour long or more, so both sides of the
 * progress bar read alike on a long audiobook or video (#192).
 */
export function playbackTime(seconds: number, duration: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const ss = String(s % 60).padStart(2, "0");
  if (duration < 3600) return `${Math.floor(s / 60)}:${ss}`;
  return `${Math.floor(s / 3600)}:${String(Math.floor(s / 60) % 60).padStart(2, "0")}:${ss}`;
}
