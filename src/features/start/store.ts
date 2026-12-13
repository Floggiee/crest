import { createStore } from "../../lib/store";
import type { Size } from "../window/panelSize";

export const startSize = createStore<Size | null>(null);
export const startViewport = createStore<Size | null>(null);
