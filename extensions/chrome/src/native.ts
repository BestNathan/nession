import type { NativeRequest } from "./messages";

declare const __NESSION_NATIVE_HOST__: string;
const HOST = __NESSION_NATIVE_HOST__;
const TIMEOUT_MS = 5_000;
const FRAME_LIMIT = 16 * 1024;

export class NativeConnection {
  readonly #port = chrome.runtime.connectNative(HOST);
  #pending?: { resolve: (reply: Record<string, unknown>) => void; reject: () => void };
  #closed = false;

  constructor(
    onClose: () => void,
    onCommand?: (message: Record<string, unknown>) => void,
    onReload?: (message: Record<string, unknown>) => void,
  ) {
    this.#port.onDisconnect.addListener(() => {
      // Consume lastError without displaying browser-supplied diagnostics.
      void chrome.runtime.lastError;
      close();
    });
    const close = () => {
      if (this.#closed) return;
      this.#closed = true;
      this.#pending?.reject();
      onClose();
    };
    this.#finish = () => {
      this.#port.disconnect();
      close();
    };
    this.#port.onMessage.addListener((reply: unknown) => {
      if (!reply || typeof reply !== "object" || Array.isArray(reply)) {
        this.close();
        return;
      }
      const record = reply as Record<string, unknown>;
      if (record.type === "command") {
        onCommand?.(record);
        return;
      }
      if (record.type === "reload_extension") {
        onReload?.(record);
        return;
      }
      if (!this.#pending) {
        this.close();
        return;
      }
      this.#pending.resolve(record);
    });
  }

  readonly #finish: () => void;

  close() {
    if (!this.#closed) this.#finish();
  }

  sendCommandReply(message: Record<string, unknown>) {
    if (this.#closed) return;
    try {
      this.#port.postMessage(message);
    } catch {
      this.close();
    }
  }

  request(message: NativeRequest): Promise<Record<string, unknown>> {
    if (this.#closed || this.#pending) return Promise.reject(new Error("Native connection unavailable"));
    if (new TextEncoder().encode(JSON.stringify(message)).length > FRAME_LIMIT) {
      return Promise.reject(new Error("Native message exceeds budget"));
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.close(), TIMEOUT_MS);
      const finish = () => {
        clearTimeout(timer);
        this.#pending = undefined;
      };
      this.#pending = {
        resolve: (reply) => { finish(); resolve(reply); },
        reject: () => { finish(); reject(new Error("Native connection unavailable")); },
      };
      try {
        this.#port.postMessage(message);
      } catch {
        this.close();
      }
    });
  }
}
