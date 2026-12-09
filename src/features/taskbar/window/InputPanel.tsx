import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { t } from "../../../i18n";
import { isNative } from "../../../platform/native";
import { taskbar, type InputOptions } from "../../../platform/services";
import { Check } from "../../../ui/iconset";
import { inputCycles, inputLang } from "../input";
import { closePanel, panel } from "../panel";
import { nextInput } from "../widgets";
import { inputMethodControls } from "./inputMethods";

export function InputPanel({ keyboard = false }: { keyboard?: boolean }) {
  const active = inputLang.use();
  const [options, setOptions] = useState<InputOptions | null>(null);
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [picked, setPicked] = useState<string | null>(null);
  const steps = inputCycles.use();
  const selected = picked ?? options?.current ?? active?.id;
  const buttons = useRef<HTMLDivElement>(null);
  const current = useRef(true);

  useEffect(() => {
    let live = true;
    let token: number | null = null;
    let outsideToken: number | null = null;
    current.current = true;
    const initial = panel.get();
    const release = (id: number) => { if (isNative) void taskbar.closeInput(id).catch(() => {}); };
    const off = isNative ? taskbar.onInputOutside((id) => {
      outsideToken = id;
      if (live && id === token && panel.get() === initial) closePanel();
    }) : undefined;
    const request = isNative ? taskbar.inputOptions() : Promise.resolve({
      token: 0,
      current: inputLang.get()?.id ?? "",
      mode: null,
      feature: null,
      choices: [
        { id: "0410", language: "Italian", name: "Italian" },
        { id: "0407", language: "German", name: "German" },
        { id: "00010409", language: "English", name: "United States-Dvorak" },
      ],
    });
    void request.then((result) => {
      if (!live || panel.get() !== initial) return release(result.token);
      if (outsideToken === result.token) return closePanel();
      token = result.token;
      setOptions(result);
      if (!keyboard) void taskbar.focus().catch(() => {});
    }, () => live && setFailed(true));
    return () => {
      live = false;
      current.current = false;
      off?.();
      if (token !== null) release(token);
    };
  }, [keyboard]);

  useEffect(() => {
    if (!options || keyboard) return;
    const list = buttons.current;
    (list?.querySelector<HTMLButtonElement>('[aria-pressed="true"]') ?? list?.querySelector<HTMLButtonElement>("button"))?.focus();
  }, [options, keyboard]);

  useEffect(() => {
    if (keyboard) buttons.current?.querySelector('[aria-pressed="true"]')?.scrollIntoView({ block: "nearest" });
  }, [keyboard, selected]);

  useEffect(() => {
    if (!keyboard || !options || busy || !steps.length) return;
    const currentId = selected ?? "";
    const id = steps.reduce((id, step) => nextInput(options.choices, id, step), currentId);
    inputCycles.set((pending) => pending.slice(steps.length));
    if (!id || id === currentId) return;
    setBusy(true);
    setFailed(false);
    void taskbar.selectInput(options.token, id).then(
      () => { if (current.current) setPicked(id); },
      () => { if (current.current) setFailed(true); },
    ).finally(() => { if (current.current) setBusy(false); });
  }, [keyboard, options, steps, selected, busy]);

  useEffect(() => {
    if (!keyboard || busy || steps.length && !failed) return;
    const initial = panel.get();
    const timer = window.setTimeout(() => { if (panel.get() === initial) closePanel(); }, failed ? 1800 : 1000);
    return () => window.clearTimeout(timer);
  }, [keyboard, options, steps, busy, failed]);

  const apply = async (action: () => void | Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setFailed(false);
    const initial = panel.get();
    try {
      await action();
      if (current.current && panel.get() === initial) closePanel();
    } catch {
      if (current.current) setFailed(true);
    } finally {
      if (current.current) setBusy(false);
    }
  };

  const select = (id: string) => {
    if (!options) return;
    void apply(() => {
      if (isNative) return taskbar.selectInput(options.token, id);
      const label = id === "0407" ? { lang: "DEU", region: "DE" } : id === "0410" ? { lang: "ITA", region: "IT" } : { lang: "ENG", region: "US" };
      inputLang.set({ id, ...label, method: null, variant: null });
    });
  };

  const controls = !keyboard && options && inputMethodControls({
    active,
    mode: options.mode,
    feature: options.feature,
    busy,
    setMode: (change) => { void apply(() => taskbar.setInputMode(options.token, change)); },
  });

  const move = (e: KeyboardEvent<HTMLDivElement>) => {
    const rows = [...(buttons.current?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    if (!rows.length) return;
    const i = rows.indexOf(document.activeElement as HTMLButtonElement);
    const next = e.key === "Home" ? 0 : e.key === "End" ? rows.length - 1
      : e.key === "ArrowDown" ? (i + 1) % rows.length
      : e.key === "ArrowUp" ? (i < 0 ? rows.length - 1 : (i - 1 + rows.length) % rows.length) : null;
    if (next === null) return;
    e.preventDefault();
    rows[next]?.focus();
  };

  return (
    <div className="flex h-full flex-col gap-2 p-3">
      <h2 className="px-2 pt-1 text-title font-semibold">{t("Eingabesprache")}</h2>
      {!options && !failed && <p role="status" className="px-2 text-footnote text-label-2">{t("Wird geladen …")}</p>}
      {failed && <p role="alert" className="px-2 text-footnote text-label-2">{t("Eingabesprache konnte nicht gewechselt werden")}</p>}
      <div ref={buttons} onKeyDown={move} aria-busy={busy} className="min-h-0 flex-1 space-y-1 overflow-y-auto pe-1">
        {options?.choices.map((choice) => (
          <button
            key={choice.id}
            type="button"
            aria-pressed={choice.id === (keyboard ? selected : active?.id)}
            aria-disabled={busy || undefined}
            className="pressable flex min-h-9 w-full items-center gap-2 rounded-xl bg-fill-2 px-3 py-1 text-start hover:bg-fill-3 focus-visible:outline-2 focus-visible:outline-accent"
            onClick={() => select(choice.id)}
          >
            <span className="min-w-0 flex-1">
              <span className="block truncate text-body text-label">{choice.name}</span>
              {choice.language && choice.language !== choice.name && <span className="block truncate text-footnote text-label-2">{choice.language}</span>}
            </span>
            {choice.id === (keyboard ? selected : active?.id) && <Check size={16} className="shrink-0 text-accent material:text-primary" aria-hidden />}
          </button>
        ))}
      </div>
      {controls && <div className="shrink-0 space-y-1 border-t border-separator pt-2">{controls}</div>}
    </div>
  );
}
