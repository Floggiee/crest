export interface MirrorData { revision: number; values: Record<string, unknown> }
export interface MirrorView { visible: boolean; data: MirrorData }

/** A live change may arrive before the full snapshot, or two deltas out of order.
 * Compare per field so an older snapshot can still fill in the untouched fields. */
export function mirrorReader(write: (name: string, value: unknown) => void) {
  const versions = new Map<string, number>();
  return ({ revision, values }: MirrorData) => {
    for (const [name, value] of Object.entries(values)) {
      if ((versions.get(name) ?? -1) >= revision) continue;
      versions.set(name, revision);
      write(name, value);
    }
  };
}
