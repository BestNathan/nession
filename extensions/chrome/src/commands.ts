import type { Access, LocalTab } from "./messages";

const MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024;
const MAX_SNAPSHOT_ELEMENTS = 256;
const MAX_SNAPSHOT_TEXT_BYTES = 16 * 1024;

export type ExternalTabCommand =
  | { op: "tab_activate"; local_id: string }
  | { op: "navigate"; local_id: string; url: string }
  | { op: "reload"; local_id: string; ignore_cache: boolean }
  | { op: "back"; local_id: string }
  | { op: "forward"; local_id: string }
  | { op: "snapshot"; local_id: string; max_elements: number; max_text_bytes: number }
  | { op: "screenshot"; local_id: string; full_page: boolean }
  | { op: "click"; local_id: string; x: number; y: number; button: string; click_count: number }
  | { op: "type"; local_id: string; x?: number | null; y?: number | null; text: string; submit: boolean }
  | { op: "press"; local_id: string; key: string; modifiers: string[] }
  | { op: "scroll"; local_id: string; x: number; y: number; delta_x: number; delta_y: number };

export type ExternalTabReply =
  | { kind: "action"; url: string; origin: string; navigated: boolean }
  | {
      kind: "snapshot";
      url: string;
      origin: string;
      title: string;
      viewport?: { width: number; height: number; scroll_x: number; scroll_y: number; device_scale_factor: number };
      elements: Array<{
        ref_id: string;
        role: string;
        name: string;
        interactive: boolean;
        disabled: boolean;
        redacted: boolean;
      }>;
      readable_text: string;
      truncated: boolean;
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
      viewport?: { width: number; height: number; scroll_x: number; scroll_y: number; device_scale_factor: number };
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

const KEY_CODES: Record<string, [string, string, number]> = {
  Enter: ["Enter", "Enter", 13],
  Tab: ["Tab", "Tab", 9],
  Escape: ["Escape", "Escape", 27],
  Backspace: ["Backspace", "Backspace", 8],
  Delete: ["Delete", "Delete", 46],
  ArrowUp: ["ArrowUp", "ArrowUp", 38],
  ArrowDown: ["ArrowDown", "ArrowDown", 40],
  ArrowLeft: ["ArrowLeft", "ArrowLeft", 37],
  ArrowRight: ["ArrowRight", "ArrowRight", 39],
  Space: [" ", "Space", 32],
};

function isPasswordNode(node: Record<string, unknown>): boolean {
  const role = ((node.role as { value?: string } | undefined)?.value ?? "").toLowerCase();
  if (role.includes("password")) return true;
  const props = Array.isArray(node.properties) ? node.properties : [];
  for (const p of props) {
    if (p && typeof p === "object" && (p as { name?: string }).name === "inputType") {
      const v = ((p as { value?: { value?: string } }).value?.value ?? "").toLowerCase();
      if (v === "password") return true;
    }
  }
  return false;
}

function buildSnapshot(
  axResult: { nodes?: Array<Record<string, unknown>> },
  maxElements: number,
  maxTextBytes: number,
) {
  const elCap = Math.min(Math.max(1, maxElements || MAX_SNAPSHOT_ELEMENTS), MAX_SNAPSHOT_ELEMENTS);
  const textCap = Math.min(
    Math.max(256, maxTextBytes || MAX_SNAPSHOT_TEXT_BYTES),
    MAX_SNAPSHOT_TEXT_BYTES,
  );
  const nodes = Array.isArray(axResult.nodes) ? axResult.nodes : [];
  const elements: Array<{
    ref_id: string;
    role: string;
    name: string;
    interactive: boolean;
    disabled: boolean;
    redacted: boolean;
  }> = [];
  const backend_node_ids: Record<string, number> = {};
  const lines: string[] = [];
  let textBytes = 0;
  let truncated = false;
  let refCounter = 1;

  for (const node of nodes) {
    if (node.ignored) continue;
    const role = (node.role as { value?: string } | undefined)?.value ?? "";
    if (!role || role === "none" || role === "generic" || role === "RootWebArea") continue;
    const name = String((node.name as { value?: unknown } | undefined)?.value ?? "").trim();
    const password = isPasswordNode(node);
    const rawValue = (node.value as { value?: unknown } | undefined)?.value;
    const value = password
      ? "[REDACTED]"
      : rawValue !== undefined && rawValue !== null
        ? String(rawValue)
        : undefined;

    if (role === "StaticText" || role === "InlineTextBox") {
      if (name && !password) {
        const piece = name.slice(0, 512);
        if (textBytes + piece.length + 1 <= textCap) {
          lines.push(piece);
          textBytes += piece.length + 1;
        } else {
          truncated = true;
        }
      }
      continue;
    }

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

    const ref_id = `e${refCounter++}`;
    if (typeof node.backendDOMNodeId === "number") {
      backend_node_ids[ref_id] = node.backendDOMNodeId;
    }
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
    elements.push({
      ref_id,
      role,
      name: password ? "[REDACTED]" : (value !== undefined && !name ? value.slice(0, 256) : name.slice(0, 256)),
      interactive,
      disabled: propBool("disabled"),
      redacted: password,
    });
  }

  return { elements, readable_text: lines.join("\n"), truncated, backend_node_ids };
}

export async function executeTabCommand(
  tabId: number,
  grant: LocalTab,
  command: ExternalTabCommand,
  onOriginDrift: (tabId: number) => void,
): Promise<ExternalTabReply> {
  let tab: chrome.tabs.Tab;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    return denied("not_found", "chrome_tab_not_found");
  }
  if (tab.incognito || !tab.url) {
    onOriginDrift(tabId);
    return denied("stale", "chrome_tab_origin_changed");
  }
  let currentOrigin: string;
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
  if (currentOrigin !== grant.origin) {
    onOriginDrift(tabId);
    return denied("stale", "chrome_tab_origin_changed");
  }
  if (MUTATING_OPS.has(command.op) && grant.access !== ("interactive" satisfies Access)) {
    return denied("permission_denied", "chrome_tab_read_only");
  }

  try {
    switch (command.op) {
      case "tab_activate": {
        await chrome.tabs.update(tabId, { active: true });
        return {
          kind: "tab_activated",
          url: tab.url,
          origin: currentOrigin,
          title: tab.title ?? "",
        };
      }
      case "navigate": {
        if (!isNavigableHttpUrl(command.url)) {
          return denied("permission_denied", "chrome_forbidden_url_scheme");
        }
        await sendCdp(tabId, "Page.navigate", { url: command.url });
        const targetOrigin = new URL(command.url).origin;
        return {
          kind: "action",
          url: command.url,
          origin: targetOrigin,
          navigated: true,
        };
      }
      case "reload": {
        await sendCdp(tabId, "Page.reload", { ignoreCache: Boolean(command.ignore_cache) });
        return { kind: "action", url: tab.url, origin: currentOrigin, navigated: true };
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
        await sendCdp(tabId, "Page.navigateToHistoryEntry", { entryId: target.id });
        const nextUrl = target.url ?? tab.url;
        const nextOrigin = isNavigableHttpUrl(nextUrl) ? new URL(nextUrl).origin : currentOrigin;
        return { kind: "action", url: nextUrl, origin: nextOrigin, navigated: true };
      }
      case "snapshot": {
        const layout = await sendCdp<{
          cssLayoutViewport?: { clientWidth?: number; clientHeight?: number };
          visualViewport?: { scale?: number };
        }>(tabId, "Page.getLayoutMetrics");
        const viewport =
          layout.cssLayoutViewport?.clientWidth && layout.cssLayoutViewport?.clientHeight
            ? {
                width: layout.cssLayoutViewport.clientWidth,
                height: layout.cssLayoutViewport.clientHeight,
                scroll_x: 0,
                scroll_y: 0,
                device_scale_factor: layout.visualViewport?.scale ?? 1,
              }
            : undefined;
        const ax = await sendCdp<{ nodes?: Array<Record<string, unknown>> }>(
          tabId,
          "Accessibility.getFullAXTree",
          { depth: 6 },
        );
        const built = buildSnapshot(ax, command.max_elements, command.max_text_bytes);
        return {
          kind: "snapshot",
          url: tab.url,
          origin: currentOrigin,
          title: tab.title ?? "",
          viewport,
          ...built,
        };
      }
      case "screenshot": {
        const shot = await sendCdp<{ data?: string }>(tabId, "Page.captureScreenshot", {
          format: "png",
          fromSurface: true,
          captureBeyondViewport: Boolean(command.full_page),
        });
        const image_b64 = shot.data ?? "";
        const byte_length = Math.floor((image_b64.length * 3) / 4);
        if (!image_b64 || byte_length > MAX_SCREENSHOT_BYTES) {
          return denied("quota_exceeded", "chrome_screenshot_too_large");
        }
        const dims = pngDimensions(image_b64);
        return {
          kind: "screenshot",
          url: tab.url,
          origin: currentOrigin,
          mime_type: "image/png",
          width_px: dims.width,
          height_px: dims.height,
          byte_length,
          image_b64,
        };
      }
      case "click": {
        const btn = command.button === "right" ? "right" : command.button === "middle" ? "middle" : "left";
        const count = Math.min(Math.max(1, command.click_count || 1), 3);
        await sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseMoved", x: command.x, y: command.y });
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mousePressed",
          x: command.x,
          y: command.y,
          button: btn,
          clickCount: count,
        });
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mouseReleased",
          x: command.x,
          y: command.y,
          button: btn,
          clickCount: count,
        });
        return { kind: "action", url: tab.url, origin: currentOrigin, navigated: false };
      }
      case "type": {
        if (typeof command.x === "number" && typeof command.y === "number") {
          await sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mousePressed", x: command.x, y: command.y, button: "left", clickCount: 1 });
          await sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseReleased", x: command.x, y: command.y, button: "left", clickCount: 1 });
        }
        await sendCdp(tabId, "Input.insertText", { text: command.text });
        if (command.submit) {
          await sendCdp(tabId, "Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
          await sendCdp(tabId, "Input.dispatchKeyEvent", { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
        }
        return { kind: "action", url: tab.url, origin: currentOrigin, navigated: false };
      }
      case "press": {
        const mapped = KEY_CODES[command.key];
        const key = mapped ? mapped[0] : command.key;
        const code = mapped ? mapped[1] : command.key;
        const vk = mapped ? mapped[2] : 0;
        const modifiers = modifierMask(command.modifiers ?? []);
        await sendCdp(tabId, "Input.dispatchKeyEvent", {
          type: "keyDown",
          key,
          code,
          windowsVirtualKeyCode: vk,
          modifiers,
        });
        await sendCdp(tabId, "Input.dispatchKeyEvent", {
          type: "keyUp",
          key,
          code,
          windowsVirtualKeyCode: vk,
          modifiers,
        });
        return { kind: "action", url: tab.url, origin: currentOrigin, navigated: false };
      }
      case "scroll": {
        await sendCdp(tabId, "Input.dispatchMouseEvent", {
          type: "mouseWheel",
          x: command.x,
          y: command.y,
          deltaX: command.delta_x,
          deltaY: command.delta_y,
        });
        return { kind: "action", url: tab.url, origin: currentOrigin, navigated: false };
      }
    }
  } catch {
    return denied("unavailable", "chrome_extension_command_failed");
  }
}
