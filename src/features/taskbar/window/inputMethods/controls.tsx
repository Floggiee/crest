import type { ReactElement } from "react";
import { t } from "../../../../i18n";
import type { InputLang, InputModeChange, InputOptions } from "../../../../platform/services";
import { Check } from "../../../../ui/iconset";

export interface InputMethodContext {
  active: InputLang | null;
  mode: InputOptions["mode"];
  feature: InputOptions["feature"];
  busy: boolean;
  setMode: (change: InputModeChange) => void;
}

type InputFeatureContext = Pick<InputMethodContext, "active" | "busy"> & {
  state: unknown;
  run: (action: string) => void;
};

export interface InputMethodFeature {
  /** Match the native provider's id and read its state before rendering. */
  id: string;
  render: (context: InputFeatureContext) => ReactElement | null;
}

export const MODE_BUTTON = "pressable flex min-h-8 items-center justify-between rounded-xl bg-fill-2 px-3 text-start text-footnote text-label hover:bg-fill-3 focus-visible:outline-2 focus-visible:outline-accent";
export const MODE_CHECK = <Check size={16} className="shrink-0 text-accent material:text-primary" aria-hidden />;

export function standardInputControls({ mode, busy, setMode }: InputMethodContext) {
  if (!mode) return null;
  const switches = [
    { setting: "open", name: t("Eingabemethode aktiv"), on: mode.open },
    { setting: "roman", name: t("Lateinische Tasteneingabe"), on: mode.roman },
  ] as const;
  const rows = switches.flatMap(({ setting, name, on }) => on === null ? [] : (
    <button key={setting} type="button" role="switch" aria-checked={on} aria-disabled={busy || undefined}
      className={`${MODE_BUTTON} w-full`}
      onClick={() => setMode({ kind: "standard", setting, on: !on })}
    >
      {name}
      {on && MODE_CHECK}
    </button>
  ));
  return rows.length ? <>{rows}</> : null;
}
