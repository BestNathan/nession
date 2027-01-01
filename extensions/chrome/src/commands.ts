import clearInputJs from '../../../crates/nession-chrome/assets/clear_input.txt';
import readSelectStateJs from '../../../crates/nession-chrome/assets/read_select_state.txt';
import selectOptionJs from '../../../crates/nession-chrome/assets/select_option.txt';
import visibleText from '../../../crates/nession-chrome/assets/visible_text.txt';
import { extractCanonicalHost, isUrlAllowedByAllowlist } from "./domainAllowlist";
import type { Access, LocalTab } from "./messages";

export type DomainAllowlistConfig = {
  enabled: boolean;
  domains: readonly string[];
};

const MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024;
const MAX_SNAPSHOT_ELEMENTS = 256;
const MAX_SNAPSHOT_TEXT_BYTES = 16 * 1024;

export type ElementBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};

export type ViewportMetrics = {
  width: number;
  height: number;
  scroll_x: number;
  scroll_y: number;
  device_scale_factor: number;
};

export type ExternalTabCommand =
  | { op: "open_owned_tab"; local_id: string; url: string; access: Access }
  | { op: "close_owned_tab"; local_id: string }
  | { op: "tab_activate"; local_id: string }
  | { op: "navigate"; local_id: string; url: string }
  | { op: "reload"; local_id: string; ignore_cache: boolean }
  | { op: "back"; local_id: string }
  | { op: "forward"; local_id: string }
  | { op: "snapshot"; local_id: string; max_elements: number; max_text_bytes: number }
  | { op: "screenshot"; local_id: string; full_page: boolean }
  | {
      op: "click";
      local_id: string;
      backend_node_id?: number | null;
      x?: number | null;
      y?: number | null;
      button: string;
      click_count: number;
    }
  | {
      op: "type";
      local_id: string;
      backend_node_id?: number | null;
      x?: number | null;
      y?: number | null;
      text: string;
      clear?: boolean;
      submit: boolean;
    }
  | {
      op: "select_option";
      local_id: string;
      backend_node_id: number;
      value?: string | null;
      label?: string | null;
      index?: number | null;
    }
  | { op: "press"; local_id: string; key: string; modifiers: string[] }
  | { op: "scroll"; local_id: string; x: number; y: number; delta_x: number; delta_y: number };

export type ExternalTabReply =
  | { kind: "owned_tab_opened"; url: string; origin: string; title: string }
  | { kind: "owned_tab_closed"; closed: boolean }
  | { kind: "action"; url: string; origin: string; navigated: boolean }
  | {
      kind: "select_option";
      outcome: { url: string; origin: string; navigated: boolean };
      selected: { value: string; label: string; index: number };
    }
  | {
      kind: "snapshot";
      url: string;
      origin: string;
      title: string;
      viewport?: ViewportMetrics;
      elements: Array<{
        ref_id: string;
        role: string;
        name: string;
        tag?: string;
        value?: string;
        selected_label?: string;
        interactive: boolean;
        disabled: boolean;
        redacted: boolean;
        frame_id?: string;
        bounds?: ElementBounds;
      }>;
      readable_text: string;
      truncated: boolean;
      truncation_reason?: string;
      backend_node_ids: Record<string, number>;
    }
  | {
      kind: "screenshot";
      url: string;
      origin: string;
      mime_type: string;
      width_px: number;
      height_px: number;
      byte_length: number;
      viewport?: ViewportMetrics;
      image_b64: string;
    }
  | { kind: "tab_activated"; url: string; origin: string; title: string }
  | { kind: "denied"; code: string; message: string };

const MUTATING_OPS = new Set([
  "navigate",
  "reload",
  "back",
  "forward",
  "click",
  "type",
  "select_option",
  "press",
  "scroll",
]);

function denied(code: string, message: string): ExternalTabReply {
  return { kind: "denied", code, message };
}

function sendCdp<T = Record<string, unknown>>(
  tabId: number,
  method: string,
  params?: Record<string, unknown>,
): Promise<T> {
  return chrome.debugger.sendCommand({ tabId }, method, params) as Promise<T>;
}

function isNavigableHttpUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    return (u.protocol === "http:" || u.protocol === "https:") && !u.username && !u.password;
  } catch {
    return false;
  }
}

function pngDimensions(b64: string): { width: number; height: number } {
  try {
    const prefix = atob(b64.slice(0, 48));
    if (prefix.length >= 24 && prefix.charCodeAt(0) === 0x89 && prefix.slice(1, 4) === "PNG") {
      const width =
        ((prefix.charCodeAt(16) << 24) |
          (prefix.charCodeAt(17) << 16) |
          (prefix.charCodeAt(18) << 8) |
          prefix.charCodeAt(19)) >>>
        0;
      const height =
        ((prefix.charCodeAt(20) << 24) |
          (prefix.charCodeAt(21) << 16) |
          (prefix.charCodeAt(22) << 8) |
          prefix.charCodeAt(23)) >>>
        0;
      return { width, height };
    }
  } catch {
    // Fallback below.
  }
  return { width: 0, height: 0 };
}

function modifierMask(modifiers: string[]): number {
  let mask = 0;
  for (const mod of modifiers) {
    switch (mod.toLowerCase()) {
      case "alt":
        mask |= 1;
        break;
      case "control":
      case "ctrl":
        mask |= 2;
        break;
      case "meta":
      case "cmd":
      case "command":
        mask |= 4;
        break;
      case "shift":
        mask |= 8;
        break;
    }
  }
  return mask;
}

export type KeyEventSpec = {
  key: string;
  code: string;
  windowsVirtualKeyCode: number;
  text?: string;
  unmodifiedText?: string;
  commands: string[];
};

const ASCII_PRINTABLE_KEYS: Record<string, [string, number]> = {
  a: ["KeyA", 65], A: ["KeyA", 65],
  b: ["KeyB", 66], B: ["KeyB", 66],
  c: ["KeyC", 67], C: ["KeyC", 67],
  d: ["KeyD", 68], D: ["KeyD", 68],
  e: ["KeyE", 69], E: ["KeyE", 69],
  f: ["KeyF", 70], F: ["KeyF", 70],
  g: ["KeyG", 71], G: ["KeyG", 71],
  h: ["KeyH", 72], H: ["KeyH", 72],
  i: ["KeyI", 73], I: ["KeyI", 73],
  j: ["KeyJ", 74], J: ["KeyJ", 74],
  k: ["KeyK", 75], K: ["KeyK", 75],
  l: ["KeyL", 76], L: ["KeyL", 76],
  m: ["KeyM", 77], M: ["KeyM", 77],
  n: ["KeyN", 78], N: ["KeyN", 78],
  o: ["KeyO", 79], O: ["KeyO", 79],
  p: ["KeyP", 80], P: ["KeyP", 80],
  q: ["KeyQ", 81], Q: ["KeyQ", 81],
  r: ["KeyR", 82], R: ["KeyR", 82],
  s: ["KeyS", 83], S: ["KeyS", 83],
  t: ["KeyT", 84], T: ["KeyT", 84],
  u: ["KeyU", 85], U: ["KeyU", 85],
  v: ["KeyV", 86], V: ["KeyV", 86],
  w: ["KeyW", 87], W: ["KeyW", 87],
  x: ["KeyX", 88], X: ["KeyX", 88],
  y: ["KeyY", 89], Y: ["KeyY", 89],
  z: ["KeyZ", 90], Z: ["KeyZ", 90],
  "0": ["Digit0", 48], ")": ["Digit0", 48],
  "1": ["Digit1", 49], "!": ["Digit1", 49],
  "2": ["Digit2", 50], "@": ["Digit2", 50],
  "3": ["Digit3", 51], "#": ["Digit3", 51],
  "4": ["Digit4", 52], "$": ["Digit4", 52],
  "5": ["Digit5", 53], "%": ["Digit5", 53],
  "6": ["Digit6", 54], "^": ["Digit6", 54],
  "7": ["Digit7", 55], "&": ["Digit7", 55],
  "8": ["Digit8", 56], "*": ["Digit8", 56],
  "9": ["Digit9", 57], "(": ["Digit9", 57],
  "`": ["Backquote", 192], "~": ["Backquote", 192],
  "-": ["Minus", 189], "_": ["Minus", 189],
  "=": ["Equal", 187], "+": ["Equal", 187],
  "[": ["BracketLeft", 219], "{": ["BracketLeft", 219],
  "]": ["BracketRight", 221], "}": ["BracketRight", 221],
  "\\": ["Backslash", 220], "|": ["Backslash", 220],
  ";": ["Semicolon", 186], ":": ["Semicolon", 186],
  "'": ["Quote", 222], '"': ["Quote", 222],
  ",": ["Comma", 188], "<": ["Comma", 188],
  ".": ["Period", 190], ">": ["Period", 190],
  "/": ["Slash", 191], "?": ["Slash", 191],
};

function editingCommands(key: string, modifiers: number): string[] {
  const hasAlt = (modifiers & 1) !== 0;
  const hasCtrl = (modifiers & 2) !== 0;
  const hasMeta = (modifiers & 4) !== 0;
  const hasShift = (modifiers & 8) !== 0;
  const primary = (hasCtrl || hasMeta) && !hasAlt;

  if (primary && !hasShift) {
    if (key === "a" || key === "A") return ["selectAll"];
    if (key === "c" || key === "C") return ["copy"];
    if (key === "x" || key === "X") return ["cut"];
    if (key === "v" || key === "V") return ["paste"];
    if (key === "z" || key === "Z") return ["undo"];
    if (key === "y" || key === "Y") return ["redo"];
    if (key === "Backspace" && hasMeta) return ["deleteToBeginningOfLine"];
    if (key === "Backspace" && hasCtrl) return ["deleteWordBackward"];
    if (key === "Delete" && hasCtrl) return ["deleteWordForward"];
    if (key === "ArrowLeft" && hasMeta) return ["moveToBeginningOfLine"];
    if (key === "ArrowRight" && hasMeta) return ["moveToEndOfLine"];
    if (key === "ArrowLeft" && hasCtrl) return ["moveWordBackward"];
    if (key === "ArrowRight" && hasCtrl) return ["moveWordForward"];
    if (key === "ArrowUp" && hasMeta) return ["moveToBeginningOfDocument"];
    if (key === "ArrowDown" && hasMeta) return ["moveToEndOfDocument"];
    return [];
  }
  if (primary && hasShift) {
    if (key === "z" || key === "Z") return ["redo"];
    if (key === "ArrowLeft" && hasMeta) return ["moveToBeginningOfLineAndModifySelection"];
    if (key === "ArrowRight" && hasMeta) return ["moveToEndOfLineAndModifySelection"];
    return [];
  }
  if (modifiers === 1) {
    if (key === "Backspace") return ["deleteWordBackward"];
    if (key === "Delete") return ["deleteWordForward"];
    if (key === "ArrowLeft") return ["moveWordBackward"];
    if (key === "ArrowRight") return ["moveWordForward"];
  }
  return [];
}

const SPECIAL_KEY_CODES: Record<string, [string, string, number, string?]> = {
  Enter: ["Enter", "Enter", 13, "\r"],
  Tab: ["Tab", "Tab", 9],
  Escape: ["Escape", "Escape", 27],
  Backspace: ["Backspace", "Backspace", 8],
  Delete: ["Delete", "Delete", 46],
  Insert: ["Insert", "Insert", 45],
  Home: ["Home", "Home", 36],
  End: ["End", "End", 35],
  PageUp: ["PageUp", "PageUp", 33],
  PageDown: ["PageDown", "PageDown", 34],
  ArrowUp: ["ArrowUp", "ArrowUp", 38],
  ArrowDown: ["ArrowDown", "ArrowDown", 40],
  ArrowLeft: ["ArrowLeft", "ArrowLeft", 37],
  ArrowRight: ["ArrowRight", "ArrowRight", 39],
  Space: [" ", "Space", 32, " "],
  " ": [" ", "Space", 32, " "],
};

export function buildKeyEventSpec(rawKey: string, modifiers: number): KeyEventSpec {
  const hasNonShiftMod = (modifiers & (1 | 2 | 4)) !== 0;
  const hasShift = (modifiers & 8) !== 0;
  const commands = editingCommands(rawKey, modifiers);
  const special = SPECIAL_KEY_CODES[rawKey];
  if (special) {
    const [key, code, windowsVirtualKeyCode, text] = special;
    return {
      key,
      code,
      windowsVirtualKeyCode,
      ...(!hasNonShiftMod && text !== undefined ? { text, unmodifiedText: text } : {}),
      commands,
    };
  }
  if (rawKey.length === 1 && Object.hasOwn(ASCII_PRINTABLE_KEYS, rawKey)) {
    const [code, windowsVirtualKeyCode] = ASCII_PRINTABLE_KEYS[rawKey];
    const effectiveKey =
      hasShift && rawKey >= "a" && rawKey <= "z" ? rawKey.toUpperCase() : rawKey;
    return {
      key: effectiveKey,
      code,
      windowsVirtualKeyCode,
      ...(!hasNonShiftMod ? { text: effectiveKey, unmodifiedText: rawKey } : {}),
      commands,
    };
  }
  return { key: rawKey, code: rawKey, windowsVirtualKeyCode: 0, commands };
}

async function dispatchCdpKey(tabId: number, rawKey: string, modifiers: number): Promise<void> {
  const spec = buildKeyEventSpec(rawKey, modifiers);
  const down: Record<string, unknown> = {
    type: "keyDown",
    key: spec.key,
    code: spec.code,
    modifiers,
  };
  if (spec.windowsVirtualKeyCode !== 0) {
    down.windowsVirtualKeyCode = spec.windowsVirtualKeyCode;
  }
  if (spec.text !== undefined) {
    down.text = spec.text;
  }
  if (spec.unmodifiedText !== undefined) {
    down.unmodifiedText = spec.unmodifiedText;
  }
  if (spec.commands.length > 0) {
    down.commands = spec.commands;
  }
  await sendCdp(tabId, "Input.dispatchKeyEvent", down);
  const up: Record<string, unknown> = {
    type: "keyUp",
    key: spec.key,
    code: spec.code,
    modifiers,
  };
  if (spec.windowsVirtualKeyCode !== 0) {
    up.windowsVirtualKeyCode = spec.windowsVirtualKeyCode;
  }
  await sendCdp(tabId, "Input.dispatchKeyEvent", up);
}

async function populateSelectState(
  tabId: number,
  backendNodeId: number,
  el: { tag?: string; value?: string; selected_label?: string },
): Promise<void> {
  try {
    const resolved = await sendCdp<{ object?: { objectId?: string } }>(tabId, "DOM.resolveNode", {
      backendNodeId,
    });
    const objectId = resolved.object?.objectId;
    if (!objectId) return;
    try {
      const resp = await sendCdp<{
        result?: { value?: { tag?: string | null; value?: string | null; selected_label?: string | null } };
      }>(tabId, "Runtime.callFunctionOn", {
        objectId,
        functionDeclaration: readSelectStateJs,
        returnByValue: true,
      });
      const val = resp.result?.value;
      if (val && typeof val === "object") {
        if (typeof val.tag === "string") el.tag = Array.from(val.tag).slice(0, 64).join("");
        if (typeof val.value === "string") el.value = Array.from(val.value).slice(0, 200).join("");
        if (typeof val.selected_label === "string") {
          el.selected_label = Array.from(val.selected_label).slice(0, 200).join("");
        }
      }
    } finally {
      await sendCdp(tabId, "Runtime.releaseObject", { objectId }).catch(() => {});
    }
  } catch {
    // Best-effort select state read; snapshot continues with AX metadata.
  }
}

const MAX_SAME_ORIGIN_FRAMES = 16;

function isPasswordNode(node: Record<string, unknown>, name: string): boolean {
  const role = ((node.role as { value?: string } | undefined)?.value ?? "").toLowerCase();
  if (role.includes("password")) return true;
  const lowerName = name.toLowerCase();
  if (lowerName.includes("password") || lowerName.includes("passcode")) return true;
  const props = Array.isArray(node.properties) ? node.properties : [];
  for (const p of props) {
    if (!p || typeof p !== "object") continue;
    const pname = (p as { name?: string }).name;
    if (pname === "inputType" || pname === "type") {
      const v = ((p as { value?: { value?: string } }).value?.value ?? "").toLowerCase();
      if (v === "password") return true;
    }
  }
  return false;
}

function quadToBounds(quad: unknown): ElementBounds | undefined {
  if (!Array.isArray(quad) || quad.length < 8) return undefined;
  const xs = [quad[0], quad[2], quad[4], quad[6]];
  const ys = [quad[1], quad[3], quad[5], quad[7]];
  if (!xs.every((v): v is number => typeof v === "number" && Number.isFinite(v))) return undefined;
  if (!ys.every((v): v is number => typeof v === "number" && Number.isFinite(v))) return undefined;
  const minX = Math.min(...xs);
  const maxX = Math.max(...xs);
  const minY = Math.min(...ys);
  const maxY = Math.max(...ys);
  const width = maxX - minX;
  const height = maxY - minY;
  if (!Number.isFinite(width) || !Number.isFinite(height) || width < 0.5 || height < 0.5) {
    return undefined;
  }
  return { x: minX, y: minY, width, height };
}

async function readViewportMetrics(tabId: number): Promise<ViewportMetrics | undefined> {
  try {
    const layout = await sendCdp<{
      cssVisualViewport?: { clientWidth?: number; clientHeight?: number; pageX?: number; pageY?: number; scale?: number };
      visualViewport?: { clientWidth?: number; clientHeight?: number; pageX?: number; pageY?: number; scale?: number };
      cssLayoutViewport?: { clientWidth?: number; clientHeight?: number; pageX?: number; pageY?: number };
    }>(tabId, "Page.getLayoutMetrics");
    const css = layout.cssVisualViewport ?? layout.visualViewport ?? layout.cssLayoutViewport;
    const width = css?.clientWidth;
    const height = css?.clientHeight;
    if (typeof width !== "number" || typeof height !== "number" || width <= 0 || height <= 0) {
      return undefined;
    }
    const rawScale = (layout.cssVisualViewport ?? layout.visualViewport)?.scale;
    const device_scale_factor =
      typeof rawScale === "number" && Number.isFinite(rawScale) && rawScale > 0 ? rawScale : 1;
    const scroll_x = typeof css?.pageX === "number" && Number.isFinite(css.pageX) ? css.pageX : 0;
    const scroll_y = typeof css?.pageY === "number" && Number.isFinite(css.pageY) ? css.pageY : 0;
    return { width, height, scroll_x, scroll_y, device_scale_factor };
  } catch {
    return undefined;
  }
}

async function readBoxModelBounds(
  tabId: number,
  backendNodeId: number,
  preferContent: boolean,
): Promise<ElementBounds | undefined> {
  const res = await sendCdp<{
    model?: { content?: unknown; border?: unknown };
  }>(tabId, "DOM.getBoxModel", { backendNodeId });
  const primary = preferContent ? res.model?.content : res.model?.border;
  const secondary = preferContent ? res.model?.border : res.model?.content;
  return quadToBounds(primary) ?? quadToBounds(secondary);
}

async function isPasswordDomNode(tabId: number, backendNodeId: number): Promise<boolean> {
  try {
    const desc = await sendCdp<{
      node?: { nodeName?: string; attributes?: string[] };
    }>(tabId, "DOM.describeNode", { backendNodeId });
    const attrs = desc.node?.attributes;
    if (!Array.isArray(attrs)) return false;
    for (let i = 0; i + 1 < attrs.length; i += 2) {
      if (attrs[i]?.toLowerCase() === "type" && attrs[i + 1]?.toLowerCase() === "password") {
        return true;
      }
    }
  } catch {
    // Best-effort DOM attribute check; AX redaction still applies.
  }
  return false;
}

type FrameTreeNode = {
  frame: { id: string; securityOrigin?: string };
  childFrames?: FrameTreeNode[];
};

async function collectSameOriginAxNodes(tabId: number, origin: string, root: FrameTreeNode) {
  const nodes: Array<Record<string, unknown>> = [];
  const pending = [root];
  let partial = false;
  let frames = 0;
  while (pending.length) {
    const branch = pending.pop()!;
    if (branch !== root && branch.frame.securityOrigin !== origin) continue;
    if (frames++ >= 32) { partial = true; break; }
    const frameId = branch.frame.id;
    try {
      const ax = await sendCdp<{nodes: Array<Record<string, unknown>>}>(tabId,
        "Accessibility.getFullAXTree", {frameId});
      for (const node of ax.nodes) {
        if (nodes.length === 12000) return { nodes, partial: true };
        nodes.push({ ...node, frameId });
      }
    } catch (error) {
      if (branch === root) throw error;
      partial = true;
    }
    for (let i = (branch.childFrames?.length ?? 0) - 1; i >= 0; i--) pending.push(branch.childFrames![i]);
  }
  return {nodes, partial};
}

// CDP's flat array is breadth-first. Use AX child order and spend the
// element budget on the main landmark before navigation and footer.
function semanticOrder(nodes: Array<Record<string, unknown>>) {
  const key = (frame: unknown, id: unknown) => JSON.stringify([frame, id]);
  const byId = new Map(nodes.map(node => [key(node.frameId, node.nodeId), node]));
  const visited = new Set<Record<string, unknown>>();
  const ordered: typeof nodes = [];
  function visit(root: Record<string, unknown>) {
    const stack = [root];
    while (stack.length) {
      const node = stack.pop()!;
      if (visited.has(node)) continue;
      visited.add(node);
      const parent = byId.get(key(node.frameId, node.parentId));
      const role = (node.role as {value?: string})?.value;
      const duplicateGroup = role === "group" && (parent?.role as {value?: string})?.value === role &&
        (parent?.name as {value?: string})?.value === (node.name as {value?: string})?.value;
      if (!duplicateGroup) ordered.push(node);
      const ids = Array.isArray(node.childIds) ? node.childIds : [];
      for (let i = ids.length - 1; i >= 0; i--) {
        const child = byId.get(key(node.frameId, ids[i]));
        if (child) stack.push(child);
      }
    }
  }
  for (const node of nodes) if ((node.role as {value?: string})?.value === "main") visit(node);
  for (const node of nodes) visit(node);
  return ordered;
}

function buildSnapshot(
  nodes: Array<Record<string, unknown>>,
  maxElements: number,
) {
  const elCap = Math.min(Math.max(1, maxElements || MAX_SNAPSHOT_ELEMENTS), MAX_SNAPSHOT_ELEMENTS);
  const elements: Array<{
    ref_id: string;
    role: string;
    name: string;
    tag?: string;
    value?: string;
    selected_label?: string;
    interactive: boolean;
    disabled: boolean;
    redacted: boolean;
    frame_id?: string;
    bounds?: ElementBounds;
  }> = [];
  const backend_node_ids: Record<string, number> = {};

  let truncated = false;
  let refCounter = 1;

  for (const node of semanticOrder(nodes)) {
    if (node.ignored) continue;
    const role = (node.role as { value?: string } | undefined)?.value ?? "";
    if (!role || role === "InlineTextBox" || role === "none" || role === "generic" || role === "RootWebArea") continue;
    const name = String((node.name as { value?: unknown } | undefined)?.value ?? "").trim();
    const password = isPasswordNode(node, name);
    if (role === "StaticText") continue;
    if (elements.length >= elCap) {
      truncated = true;
      continue;
    }

    const props = Array.isArray(node.properties) ? node.properties : [];
    const propBool = (propName: string): boolean => {
      const found = props.find((p) => p && typeof p === "object" && (p as { name?: string }).name === propName);
      const val = (found as { value?: { value?: unknown } } | undefined)?.value?.value;
      return val === true || val === "true";
    };

    if (propBool("hidden")) continue;
    const ref_id = `e${refCounter++}`;
    if (typeof node.backendDOMNodeId === "number") {
      backend_node_ids[ref_id] = node.backendDOMNodeId;
    }
    const frame_id = typeof node.frameId === "string" ? node.frameId : undefined;
    const interactive = [
      "button",
      "link",
      "textbox",
      "searchbox",
      "combobox",
      "checkbox",
      "radio",
      "menuitem",
      "tab",
      "switch",
      "slider",
    ].includes(role.toLowerCase());
    const lowerRole = role.toLowerCase();
    const rawValue = !password && (lowerRole === "combobox" || lowerRole === "listbox")
      ? String((node.value as { value?: unknown } | undefined)?.value ?? "").trim()
      : "";
    elements.push({
      ref_id,
      role,
      name: password ? "[REDACTED]" : Array.from(name).slice(0, 200).join(""),
      ...(rawValue ? { selected_label: Array.from(rawValue).slice(0, 200).join("") } : {}),
      interactive,
      disabled: propBool("disabled"),
      redacted: password,
      ...(frame_id ? { frame_id } : {}),
    });
  }

  return { elements, truncated, backend_node_ids };
}

async function readOwnedDocumentMeta(
  tabId: number,
): Promise<{ url: string; origin: string; title: string } | undefined> {
  try {
    const tree = await sendCdp<{
      frameTree?: { frame?: { id?: string; url?: string; securityOrigin?: string } };
    }>(tabId, "Page.getFrameTree");
    const frame = tree.frameTree?.frame;
    const url = frame?.url ?? "";
    if (!url || !isNavigableHttpUrl(url)) return undefined;
    const origin = new URL(url).origin;
    let title = "";
    if (frame?.id) {
      try {
        const world = await sendCdp<{ executionContextId: number }>(
          tabId,
          "Page.createIsolatedWorld",
          { frameId: frame.id, worldName: "nession-meta" },
        );
        const res = await sendCdp<{ result?: { value?: unknown } }>(
          tabId,
          "Runtime.callFunctionOn",
          {
            executionContextId: world.executionContextId,
            functionDeclaration: "function() { return String(document.title || '').slice(0, 200); }",
            returnByValue: true,
          },
        );
        if (typeof res.result?.value === "string") title = res.result.value;
      } catch {
        // Title is optional metadata; URL/origin authority comes from Page.getFrameTree.
      }
    }
    return { url, origin, title };
  } catch {
    return undefined;
  }
}

export async function executeTabCommand(
  tabId: number,
  grant: LocalTab,
  command: ExternalTabCommand,
  onOriginDrift: (tabId: number) => void,
  allowlist: DomainAllowlistConfig = { enabled: false, domains: [] },
  onOwnedOriginUpdated?: (tabId: number, origin: string) => void,
): Promise<ExternalTabReply> {
  if (command.op === "open_owned_tab" || command.op === "close_owned_tab") {
    return denied("invalid_request", "chrome_invalid_tab_command");
  }
  const owned = grant.ownership === "owned";
  let tab: chrome.tabs.Tab;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    return denied("not_found", "chrome_tab_not_found");
  }
  if (tab.incognito) {
    onOriginDrift(tabId);
    return denied("stale", "chrome_tab_origin_changed");
  }
  let currentUrl: string;
  let currentOrigin: string;
  let currentTitle: string;
  if (owned) {
    const meta = await readOwnedDocumentMeta(tabId);
    if (!meta) {
      onOriginDrift(tabId);
      return denied("permission_denied", "chrome_forbidden_url_scheme");
    }
    if (!isUrlAllowedByAllowlist(meta.url, allowlist.enabled, allowlist.domains)) {
      onOriginDrift(tabId);
      return denied("permission_denied", "chrome_domain_not_allowed");
    }
    currentUrl = meta.url;
    currentOrigin = meta.origin;
    currentTitle = meta.title;
    if (currentOrigin !== grant.origin) {
      grant.origin = currentOrigin;
      onOwnedOriginUpdated?.(tabId, currentOrigin);
    }
  } else {
    if (!tab.url) {
      onOriginDrift(tabId);
      return denied("stale", "chrome_tab_origin_changed");
    }
    try {
      const parsed = new URL(tab.url);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        onOriginDrift(tabId);
        return denied("permission_denied", "chrome_forbidden_url_scheme");
      }
      currentOrigin = parsed.origin;
    } catch {
      onOriginDrift(tabId);
      return denied("stale", "chrome_tab_origin_changed");
    }
    currentUrl = tab.url;
    currentTitle = tab.title ?? "";
    if (currentOrigin !== grant.origin) {
      onOriginDrift(tabId);
      return denied("stale", "chrome_tab_origin_changed");
    }
  }
  if (MUTATING_OPS.has(command.op) && grant.access !== ("interactive" satisfies Access)) {
    return denied("permission_denied", "chrome_tab_read_only");
  }

  try {
    switch (command.op) {
      case "tab_activate": {
        if (owned) {
          return denied("permission_denied", "chrome_owned_tab_background_only");
        }
        await chrome.tabs.update(tabId, { active: true });
        return {
          kind: "tab_activated",
          url: currentUrl,
          origin: currentOrigin,
          title: currentTitle,
        };
      }
      case "navigate": {
        if (!extractCanonicalHost(command.url)) {
          return denied("permission_denied", "chrome_forbidden_url_scheme");
        }
        if (owned) {
          if (!isUrlAllowedByAllowlist(command.url, allowlist.enabled, allowlist.domains)) {
            return denied("permission_denied", "chrome_domain_not_allowed");
          }
        }
        const targetOrigin = new URL(command.url).origin;
        if (!owned && targetOrigin !== grant.origin) {
          return denied("permission_denied", "chrome_navigation_outside_authorized_origin");
        }
        await sendCdp(tabId, "Page.navigate", { url: command.url });
        // Re-check landed frame URL after navigation/redirects for owned tabs.
        if (owned) {
          const after = await readOwnedDocumentMeta(tabId);
          if (after) {
            if (!isUrlAllowedByAllowlist(after.url, allowlist.enabled, allowlist.domains)) {
              onOriginDrift(tabId);
              return denied("permission_denied", "chrome_domain_not_allowed");
            }
            if (after.origin !== grant.origin) {
              grant.origin = after.origin;
              onOwnedOriginUpdated?.(tabId, after.origin);
            }
            return {
              kind: "action",
              url: after.url,
              origin: after.origin,
              navigated: true,
            };
          }
        }
        return {
          kind: "action",
          url: command.url,
          origin: targetOrigin,
          navigated: true,
        };
      }
      case "reload": {
        await sendCdp(tabId, "Page.reload", { ignoreCache: Boolean(command.ignore_cache) });
        return { kind: "action", url: currentUrl, origin: currentOrigin, navigated: true };
      }
      case "back":
      case "forward": {
        const hist = await sendCdp<{ currentIndex?: number; entries?: Array<{ id: number; url?: string }> }>(
          tabId,
          "Page.getNavigationHistory",
        );
        const idx = hist.currentIndex ?? 0;
        const entries = hist.entries ?? [];
        const targetIdx = command.op === "back" ? idx - 1 : idx + 1;
        const target = entries[targetIdx];
        if (!target) {
          return denied("conflict", "chrome_history_boundary");
        }
        const nextUrl = target.url ?? currentUrl;
        if (!extractCanonicalHost(nextUrl)) {
          return denied("permission_denied", "chrome_forbidden_url_scheme");
        }
        const nextOrigin = new URL(nextUrl).origin;
        if (owned) {
          if (!isUrlAllowedByAllowlist(nextUrl, allowlist.enabled, allowlist.domains)) {
            return denied("permission_denied", "chrome_domain_not_allowed");
          }
          if (nextOrigin !== grant.origin) {
            grant.origin = nextOrigin;
            onOwnedOriginUpdated?.(tabId, nextOrigin);
          }
        } else if (nextOrigin !== grant.origin) {
          return denied("permission_denied", "chrome_navigation_outside_authorized_origin");
        }
        await sendCdp(tabId, "Page.navigateToHistoryEntry", { entryId: target.id });
        return { kind: "action", url: nextUrl, origin: nextOrigin, navigated: true };
      }
      case "snapshot": {
        const deadline = performance.now() + 10000;
        const viewport = await readViewportMetrics(tabId);
        await sendCdp(tabId, "Accessibility.enable").catch(() => {});
        await sendCdp(tabId, "DOM.enable").catch(() => {});
        const tree = await sendCdp<{frameTree: FrameTreeNode}>(tabId, "Page.getFrameTree");
        const ax = await collectSameOriginAxNodes(tabId, currentOrigin, tree.frameTree);
        const built = buildSnapshot(ax.nodes, command.max_elements);
        const world = await sendCdp<{executionContextId: number}>(tabId, "Page.createIsolatedWorld", {
          frameId: tree.frameTree.frame.id, worldName: "nession-perception",
        });
        const reading = await sendCdp<{result: {value?: {text: string; truncated: boolean; reason?: string}}}>(tabId, "Runtime.callFunctionOn", {
          executionContextId: world.executionContextId, functionDeclaration: visibleText, returnByValue: true,
          arguments: [{value: currentOrigin}, {value: Math.min(MAX_SNAPSHOT_TEXT_BYTES, Math.max(64, command.max_text_bytes))}],
        });
        const result = reading.result.value;
        if (!result) return denied("stale", "chrome_snapshot_document_changed");
        built.truncated ||= result.truncated || ax.partial;
        for (const el of built.elements) {
          if (performance.now() > deadline) return denied("unavailable", "chrome_snapshot_timeout");
          const bid = built.backend_node_ids[el.ref_id];
          if (typeof bid !== "number") continue;
          const lowerRole = el.role.toLowerCase();
          if (!el.redacted && (lowerRole === "textbox" || lowerRole === "searchbox")) {
            if (await isPasswordDomNode(tabId, bid)) {
              el.redacted = true;
              el.name = "[REDACTED]";
            }
          }
          if (el.interactive) {
            try {
              const bounds = await readBoxModelBounds(tabId, bid, false);
              if (bounds) {
                el.bounds = bounds;
              }
            } catch {
              // Hidden or detached nodes omit bounds; click fails closed as stale.
            }
            if (!el.redacted && (lowerRole === "combobox" || lowerRole === "listbox")) {
              await populateSelectState(tabId, bid, el);
            }
          }
        }
        return {
          kind: "snapshot",
          url: currentUrl,
          origin: currentOrigin,
          title: currentTitle,
          viewport,
          ...built,
          readable_text: result.text,
          truncation_reason: result.reason ?? (ax.partial ? "frame_or_node_budget" : undefined) ?? (built.truncated ? "ax_budget" : undefined),
        };
      }
      case "screenshot": {
        const viewport = await readViewportMetrics(tabId);
        const shot = await sendCdp<{ data?: string }>(tabId, "Page.captureScreenshot", {
          format: "png",
          fromSurface: true,
          captureBeyondViewport: Boolean(command.full_page),
        });
        const image_b64 = shot.data ?? "";
        const padding = image_b64.endsWith("==") ? 2 : image_b64.endsWith("=") ? 1 : 0;
        const byte_length = Math.floor((image_b64.length * 3) / 4) - padding;
        if (!image_b64 || byte_length > MAX_SCREENSHOT_BYTES) {
          return denied("quota_exceeded", "chrome_screenshot_too_large");
        }
        const dims = pngDimensions(image_b64);
        return {
          kind: "screenshot",
          url: currentUrl,
          origin: currentOrigin,
          mime_type: "image/png",
          width_px: dims.width,
          height_px: dims.height,
          byte_length,
          viewport,
          image_b64,
        };
      }
      case "click": {
        const btn = command.button === "right" ? "right" : command.button === "middle" ? "middle" : "left";
        const count = Math.min(Math.max(1, command.click_count || 1), 3);
        let x: number;
        let y: number;
        if (typeof command.backend_node_id === "number") {
          await sendCdp(tabId, "DOM.enable").catch(() => {});
          await sendCdp(tabId, "DOM.scrollIntoViewIfNeeded", {
            backendNodeId: command.backend_node_id,
          }).catch(() => {});
          let box: ElementBounds | undefined;
          try {
            box = await readBoxModelBounds(tabId, command.backend_node_id, true);
          } catch {
            return denied("stale", "chrome_element_ref_stale");
          }
          if (!box) {
            return denied("stale", "chrome_element_not_visible");
          }
          x = box.x + box.width / 2;
          y = box.y + box.height / 2;
          const viewport = await readViewportMetrics(tabId);
          if (viewport && (x < 0 || y < 0 || x > viewport.width || y > viewport.height)) {
            return denied("stale", "chrome_element_not_visible");
          }
        } else if (
          typeof command.x === "number" &&
          typeof command.y === "number" &&
          Number.isFinite(command.x) &&
          Number.isFinite(command.y)
        ) {
          x = command.x;
          y = command.y;
        } else {
          return denied("stale", "chrome_element_bounds_missing");
        }
        await sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mousePressed",
          x,
          y,
          button: btn,
          clickCount: count,
        });
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mouseReleased",
          x,
          y,
          button: btn,
          clickCount: count,
        });
        return { kind: "action", url: currentUrl, origin: currentOrigin, navigated: false };
      }
      case "type": {
        if (typeof command.backend_node_id === "number") {
          await sendCdp(tabId, "DOM.enable").catch(() => {});
          await sendCdp(tabId, "DOM.scrollIntoViewIfNeeded", {
            backendNodeId: command.backend_node_id,
          }).catch(() => {});
          try {
            await sendCdp(tabId, "DOM.focus", { backendNodeId: command.backend_node_id });
          } catch {
            return denied("stale", "chrome_element_ref_stale");
          }
        } else if (
          typeof command.x === "number" &&
          typeof command.y === "number" &&
          Number.isFinite(command.x) &&
          Number.isFinite(command.y)
        ) {
          await sendCdp(tabId, "Input.dispatchMouseEvent", {
            type: "mousePressed",
            x: command.x,
            y: command.y,
            button: "left",
            clickCount: 1,
          });
          await sendCdp(tabId, "Input.dispatchMouseEvent", {
            type: "mouseReleased",
            x: command.x,
            y: command.y,
            button: "left",
            clickCount: 1,
          });
        }
        if (command.clear) {
          await sendCdp(tabId, "DOM.enable").catch(() => {});
          let objectId: string | undefined;
          if (typeof command.backend_node_id === "number") {
            try {
              const resolved = await sendCdp<{ object?: { objectId?: string } }>(
                tabId,
                "DOM.resolveNode",
                { backendNodeId: command.backend_node_id },
              );
              objectId = resolved.object?.objectId;
            } catch {
              return denied("stale", "chrome_element_ref_stale");
            }
          } else {
            const doc = await sendCdp<{ root?: { nodeId?: number } }>(
              tabId,
              "DOM.getDocument",
              { depth: 0 },
            );
            const rootId = doc.root?.nodeId;
            if (!rootId) return denied("invalid_request", "chrome_clear_no_focused_element");
            const focused = await sendCdp<{ nodeId?: number }>(tabId, "DOM.querySelector", {
              nodeId: rootId,
              selector: ":focus",
            });
            if (!focused.nodeId) return denied("invalid_request", "chrome_clear_no_focused_element");
            const resolved = await sendCdp<{ object?: { objectId?: string } }>(
              tabId,
              "DOM.resolveNode",
              { nodeId: focused.nodeId },
            );
            objectId = resolved.object?.objectId;
          }
          if (!objectId) return denied("stale", "chrome_element_ref_stale");
          let clearResult: { ok?: boolean; code?: string; error?: string; remaining_non_empty?: boolean } | undefined;
          try {
            const resp = await sendCdp<{
              result?: {
                value?: { ok?: boolean; code?: string; error?: string; remaining_non_empty?: boolean };
              };
            }>(tabId, "Runtime.callFunctionOn", {
              objectId,
              functionDeclaration: clearInputJs,
              returnByValue: true,
            });
            clearResult = resp.result?.value;
          } finally {
            await sendCdp(tabId, "Runtime.releaseObject", { objectId }).catch(() => {});
          }
          if (!clearResult?.ok) {
            return denied(clearResult?.code ?? "invalid_request", clearResult?.error ?? "chrome_element_not_editable");
          }
          if (clearResult.remaining_non_empty && command.text.length > 0) {
            await dispatchCdpKey(tabId, "a", 2);
          }
        }
        if (command.text.length > 0) {
          await sendCdp(tabId, "Input.insertText", { text: command.text });
        }
        if (command.submit) {
          await dispatchCdpKey(tabId, "Enter", 0);
        }
        return { kind: "action", url: currentUrl, origin: currentOrigin, navigated: false };
      }
      case "select_option": {
        if (typeof command.backend_node_id !== "number") {
          return denied("stale", "chrome_element_ref_stale");
        }
        const hasVal = command.value !== undefined && command.value !== null;
        const hasLabel = command.label !== undefined && command.label !== null;
        const hasIndex = command.index !== undefined && command.index !== null;
        const matchCount = Number(hasVal) + Number(hasLabel) + Number(hasIndex);
        if (matchCount === 0) return denied("invalid_request", "chrome_select_option_matcher_required");
        if (matchCount > 1) return denied("invalid_request", "chrome_select_option_matcher_conflict");
        const matcherKind = hasVal ? "value" : hasLabel ? "label" : "index";
        const matcherValue = hasVal ? command.value : hasLabel ? command.label : command.index;
        await sendCdp(tabId, "DOM.enable").catch(() => {});
        await sendCdp(tabId, "DOM.scrollIntoViewIfNeeded", {
          backendNodeId: command.backend_node_id,
        }).catch(() => {});
        let objectId: string | undefined;
        try {
          const resolved = await sendCdp<{ object?: { objectId?: string } }>(
            tabId,
            "DOM.resolveNode",
            { backendNodeId: command.backend_node_id },
          );
          objectId = resolved.object?.objectId;
        } catch {
          return denied("stale", "chrome_element_ref_stale");
        }
        if (!objectId) return denied("stale", "chrome_element_ref_stale");
        let selResult: {
          ok?: boolean;
          code?: string;
          error?: string;
          value?: string;
          label?: string;
          index?: number;
        } | undefined;
        try {
          const resp = await sendCdp<{
            result?: { value?: typeof selResult };
          }>(tabId, "Runtime.callFunctionOn", {
            objectId,
            functionDeclaration: selectOptionJs,
            arguments: [{ value: matcherKind }, { value: matcherValue }],
            returnByValue: true,
          });
          selResult = resp.result?.value;
        } finally {
          await sendCdp(tabId, "Runtime.releaseObject", { objectId }).catch(() => {});
        }
        if (!selResult?.ok) {
          return denied(
            selResult?.code ?? "unavailable",
            selResult?.error ?? "chrome_extension_command_failed",
          );
        }
        return {
          kind: "select_option",
          outcome: { url: currentUrl, origin: currentOrigin, navigated: false },
          selected: {
            value: String(selResult.value ?? ""),
            label: String(selResult.label ?? ""),
            index: Number(selResult.index ?? 0),
          },
        };
      }
      case "press": {
        const modifiers = modifierMask(command.modifiers ?? []);
        await dispatchCdpKey(tabId, command.key, modifiers);
        return { kind: "action", url: currentUrl, origin: currentOrigin, navigated: false };
      }
      case "scroll": {
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mouseWheel",
          x: command.x,
          y: command.y,
          deltaX: command.delta_x,
          deltaY: command.delta_y,
        });
        return { kind: "action", url: currentUrl, origin: currentOrigin, navigated: false };
      }
    }
  } catch {
    return denied("unavailable", "chrome_extension_command_failed");
  }
}
