import { MOTION_STYLES } from "./protocol";

const key = (node: Node | null) => node instanceof Element ? node.getAttribute("data-mirror-key") : null;

function compatible(before: Node, after: Node): boolean {
  return before.nodeType === after.nodeType && before.nodeName === after.nodeName
    && (!(before instanceof Element) || after instanceof Element && before.namespaceURI === after.namespaceURI);
}

const styleOf = (node: Element) => (node instanceof HTMLElement || node instanceof SVGElement) ? node.style : null;

/** Patches a snapshot in place. The source DOM keys are stable across reorderings and unrelated content updates. */
export class MirrorDom {
  private readonly staticStyles = new WeakMap<Element, string | null>();
  private readonly root: Element;

  constructor(root: Element) { this.root = root; }

  show(html: string) {
    const template = document.createElement("template");
    template.innerHTML = html;
    this.patchChildren(this.root, template.content);
  }

  private patchChildren(parent: Element, incoming: ParentNode) {
    const keyed = new Map(Array.from(parent.children).flatMap((node) => {
      const id = key(node);
      return id === null ? [] : [[id, node] as const];
    }));
    let cursor = parent.firstChild;
    for (const wanted of incoming.childNodes) {
      const id = key(wanted);
      const candidate = id !== null ? keyed.get(id) : key(cursor) === null ? cursor : null;
      let node: Node;
      if (candidate && compatible(candidate, wanted)) {
        node = candidate;
        if (node !== cursor) {
          const moveBefore = (parent as Element & { moveBefore?: (child: Node, before: Node | null) => void }).moveBefore;
          if (moveBefore) moveBefore.call(parent, node, cursor);
          else parent.insertBefore(node, cursor);
        }
        this.patch(node, wanted);
      } else {
        node = wanted.cloneNode(true);
        parent.insertBefore(node, cursor);
      }
      cursor = node.nextSibling;
    }
    while (cursor) {
      const after = cursor.nextSibling;
      parent.removeChild(cursor);
      cursor = after;
    }
  }

  private patch(node: Node, wanted: Node) {
    if (!(node instanceof Element) || !(wanted instanceof Element)) {
      if (node.nodeValue !== wanted.nodeValue) node.nodeValue = wanted.nodeValue;
      return;
    }

    for (const attr of Array.from(node.attributes)) {
      if (attr.name === "style" || attr.name === "src" && wanted.hasAttribute("data-mirror-img")) continue;
      if (!wanted.hasAttributeNS(attr.namespaceURI, attr.localName)) node.removeAttributeNS(attr.namespaceURI, attr.localName);
    }
    for (const attr of wanted.attributes) {
      if (attr.name !== "style" && node.getAttributeNS(attr.namespaceURI, attr.localName) !== attr.value) {
        node.setAttributeNS(attr.namespaceURI, attr.name, attr.value);
      }
    }
    this.patchStyle(node, wanted.getAttribute("style"));
    this.patchChildren(node, wanted);
  }

  private patchStyle(node: Element, value: string | null) {
    if (this.staticStyles.get(node) === value) return;
    const style = styleOf(node);
    const owned = node.hasAttribute("data-mirror-cycle") ? ["transform", "opacity"]
      : node.hasAttribute("data-mirror-sample") ? MOTION_STYLES : [];
    const animated = style ? owned.map((name) => [name, style.getPropertyValue(name)] as const) : [];
    if (value === null) node.removeAttribute("style");
    else node.setAttribute("style", value);
    for (const [name, current] of animated) if (current) style?.setProperty(name, current);
    this.staticStyles.set(node, value);
  }
}
