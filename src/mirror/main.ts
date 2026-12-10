import "../styles/global.css";
// The copy draws the notch's markup, whose pet, theme and notch-shape rules live in these sheets.
import "../features/themes/themes.css";
import "../notch/pet/pet.css";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { MirrorDom } from "./dom";
import { MirrorAnimations } from "./motion";
import type { MirrorMotion, MirrorPicture, MirrorView } from "./protocol";

/*
 * Entry of a copy of the closed notch on another monitor ("All monitors", mirror.html, src-tauri/src/mirror.rs). No React and
 * no app state: it patches the closed notch and plays visual updates locally. The window is click-through;
 * Rust reads the pointer over it and moves the notch here.
 */

const root = document.getElementById("root")!;
root.hidden = true;
const dom = new MirrorDom(root);
const animations = new MirrorAnimations(root);
const mirrorWindow = getCurrentWebviewWindow();
let revision = 0, sequence = 0;
let images: string[] = [];
let imageRevision = 0;
let visible = false, still = false, seeded = false;
let visibilityEpoch = 0, fetchingEpoch: number | null = null, neededSequence = 0;
let stream: Promise<(() => void)[]> | null = null;

function show(p: MirrorPicture) {
  if (!visible || !p.html || p.revision < revision || p.revision === revision && p.sequence < sequence) return;
  neededSequence = Math.max(neededSequence, p.sequence);
  if (p.images) {
    images = p.images;
    imageRevision = p.imageRevision;
  }
  if (p.imageRevision !== imageRevision) {
    refresh();
    return;
  }
  if (p.revision !== revision) {
    const doc = document.documentElement;
    if (doc.style.cssText !== p.root) doc.style.cssText = p.root;
    if (p.theme) doc.dataset.theme = p.theme;
    else delete doc.dataset.theme;
    doc.dataset.design = p.design || "crest";
    doc.lang = p.lang;
    doc.dir = p.dir;
    // The source is Crest's own DOM serialized by the browser. The mirror keeps the same CSP as the notch.
    dom.show(p.html);
    bindImages();
  }
  revision = p.revision;
  sequence = p.sequence;
  still = p.still;
  animations.cyclesFromPicture(still);
  animations.samplesFromPicture(p.motion, seeded && !still);
  seeded = true;
  root.hidden = false;
}

function bindImages() {
  for (const img of root.querySelectorAll<HTMLImageElement>("img[data-mirror-img]")) {
    const src = images[Number(img.dataset.mirrorImg)];
    if (src && img.getAttribute("src") !== src) img.src = src;
    else if (!src) img.removeAttribute("src");
  }
}

function receive(update: MirrorMotion) {
  if (!visible || update.revision < revision || update.sequence <= sequence) return;
  neededSequence = Math.max(neededSequence, update.sequence);
  if (!seeded || update.revision !== revision) {
    refresh();
    return;
  }
  sequence = update.sequence;
  animations.samplesFromUpdate(update.samples, !still);
}

function refresh() {
  const epoch = visibilityEpoch;
  if (fetchingEpoch === epoch) return;
  const wanted = neededSequence;
  fetchingEpoch = epoch;
  void invoke<MirrorView>("mirror_picture").then((state) => {
    if (visibilityEpoch !== epoch) return;
    setVisible(state.visible);
    if (visible) show(state.picture);
  }).catch(() => {}).finally(() => {
    if (fetchingEpoch !== epoch) return;
    fetchingEpoch = null;
    if (visibilityEpoch === epoch && visible && neededSequence > Math.max(wanted, sequence)) refresh();
  });
}

function setVisible(on: boolean) {
  if (visible === on) return;
  visibilityEpoch++;
  visible = on;
  if (on) {
    const listeners = Promise.all([
      mirrorWindow.listen<MirrorPicture>("mirror://picture", (e) => show(e.payload)),
      mirrorWindow.listen<MirrorMotion>("mirror://motion", (e) => receive(e.payload)),
    ]);
    stream = listeners;
    // Read again once subscribed to include updates that came in while this mirror was hidden.
    void listeners.then(() => { if (stream === listeners) refresh(); }).catch(() => {});
  } else {
    seeded = false;
    root.hidden = true;
    animations.stop();
    void stream?.then((off) => off.forEach((cancel) => cancel())).catch(() => {});
    stream = null;
  }
}

void mirrorWindow.listen<boolean>("mirror://visible", (e) => setVisible(e.payload)).then(refresh).catch(() => {});
