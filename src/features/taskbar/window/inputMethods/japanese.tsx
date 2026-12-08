import { t } from "../../../../i18n";
import { MODE_BUTTON, MODE_CHECK, type InputMethodFeature } from "./controls";

type JapaneseScript = "hiragana" | "alphanumeric";
type JapaneseMode = { script: JapaneseScript | null; kana: boolean | null; kana_shortcut: boolean };
type JapaneseAction = JapaneseScript | "kanaRomaji";

function readMode(state: unknown): JapaneseMode | null {
  if (!state || typeof state !== "object" || !("script" in state) || !("kana" in state) || !("kana_shortcut" in state)) return null;
  const { script, kana, kana_shortcut } = state;
  if (script !== null && script !== "hiragana" && script !== "alphanumeric") return null;
  if ((kana !== null && typeof kana !== "boolean") || typeof kana_shortcut !== "boolean") return null;
  return { script, kana, kana_shortcut };
}

export const japaneseInput: InputMethodFeature = {
  id: "microsoftJapanese",
  render({ state, busy, run }) {
    const mode = readMode(state);
    return mode && <JapaneseControls mode={mode} busy={busy} run={run} />;
  },
};

function JapaneseControls({ mode, busy, run }: { mode: JapaneseMode; busy: boolean; run: (action: JapaneseAction) => void }) {
  const typing = mode.kana == null ? null : mode.kana ? t("Kana-Eingabe") : t("Romaji-Eingabe");
  const scripts = [
    { script: "hiragana", name: t("Hiragana"), mark: "あ" },
    { script: "alphanumeric", name: t("Alphanumerisch"), mark: "A" },
  ] as const;
  return (
    <>
      <div className="grid grid-cols-2 gap-1">
        {scripts.map(({ script, name, mark }) => (
          <button key={script} type="button" className={MODE_BUTTON} aria-pressed={mode.script === script} aria-disabled={busy || undefined}
            onClick={() => run(script)}
          >
            {name}
            <span className="flex items-center gap-1.5" aria-hidden>
              <span className="text-label-2">{mark}</span>
              {mode.script === script && MODE_CHECK}
            </span>
          </button>
        ))}
      </div>
      {mode.kana_shortcut ? (
        <button type="button" className={`${MODE_BUTTON} w-full gap-2`} aria-disabled={busy || undefined} onClick={() => run("kanaRomaji")}>
          {t("Kana-/Romaji-Eingabe umschalten")}
          {typing && <span className="shrink-0 rounded-full bg-fill-3 px-2 py-0.5 text-caption text-label-2">{typing}</span>}
        </button>
      ) : typing && <p className="px-3 py-1 text-footnote text-label-2">{typing}</p>}
    </>
  );
}
