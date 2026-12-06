import { t } from "../../i18n";
import { settings, updateSettings } from "../../settings/store";
import { Segmented } from "../../ui/controls";
import { INTERVALS, normalizeInterval } from "./interval";

/** "500 ms" under a second, "2 s" from one up. */
export const intervalLabel = (n: number) => (n < 1 ? t("{n} ms", { n: n * 1000 }) : t("{n} s", { n }));

/**
 * How many seconds apart the Hardware tool reads (#103), for its header. It goes in the ports button's header group (PortsEntry's
 * `before`): a header group of its own would lie over that one, and the top one takes the clicks.
 */
export function IntervalSwitch() {
  const interval = settings.use().system.interval;
  return (
    <Segmented
      id="system-interval"
      label={t("Aktualisierungsintervall")}
      size="sm"
      value={String(interval)}
      onChange={(v) => updateSettings((cur) => ({ system: { ...cur.system, interval: normalizeInterval(Number(v)) } }))}
      options={INTERVALS.map((n) => ({ value: String(n), label: intervalLabel(n) }))}
    />
  );
}
