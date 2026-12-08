import { standardInputControls, type InputMethodContext, type InputMethodFeature } from "./controls";
import { japaneseInput } from "./japanese";

/** Register method-specific controls here, using the same id as the native provider. */
const features: readonly InputMethodFeature[] = [japaneseInput];

export function inputMethodControls(context: InputMethodContext) {
  const { active, busy, feature, setMode } = context;
  if (!feature) return standardInputControls(context);
  const controls = features.find(({ id }) => id === feature.id);
  return controls?.render({
    active,
    busy,
    state: feature.state,
    run: (action) => setMode({ kind: "feature", id: feature.id, action }),
  }) ?? null;
}
