import { executeTabCommand } from "./commands";
import type { ExternalTabCommand, ExternalTabReply } from "./commands";
import { isSecret, isUuid, label } from "./messages";
import type { Agent, Connection, LocalTab, PopupCommand, PopupState } from "./messages";
import { NativeConnection } from "./native";

type Pairing = { agent_id: string; alias: string; credential: string };

const POPUP = chrome.runtime.getURL("popup.html");
const TAB_LIMIT = 32;
const grants = new Map<number, LocalTab>();
const attached = new Set<number>();
const changingDebugger = new Set<number>();
let channel: NativeConnection | undefined;
let agent: Agent | undefined;
let generation: string | undefined;
let pairing: Pairing | undefined;
let connection: Connection = "offline";
let retryDelay = 500;
let timer: ReturnType<typeof setTimeout> | undefined;
let busy = false;
let dirty = false;
let tabRevision = 0;

const profile = initialize();

async function initialize() {
  await chrome.storage.local.setAccessLevel({ accessLevel: "TRUSTED_CONTEXTS" });
  const { installation_id, paired_agent } = await chrome.storage.local.get(["installation_id", "paired_agent"]);
  const saved = paired_agent as Partial<Pairing> | undefined;
  if (saved && label(saved.agent_id, 128) && label(saved.alias, 64) && isSecret(saved.credential)) {
    pairing = { agent_id: saved.agent_id, alias: saved.alias, credential: saved.credential };
  }
  if (isUuid(installation_id)) return installation_id;
  const id = crypto.randomUUID();
  await chrome.storage.local.set({ installation_id: id });
  return id;
}

function wake(delay: number, task: () => void) {
  clearTimeout(timer);
  timer = setTimeout(task, delay);
}

function disconnected(lost: NativeConnection) {
  if (channel !== lost) return;
  channel = undefined;
  generation = undefined;
  agent = undefined;
  withdrawAll();
  dirty = false;
  connection = "offline";
  wake(retryDelay, () => void connect());
  retryDelay = Math.min(retryDelay * 2, 15_000);
}

async function connect() {
  if (channel) return;
  if (busy) {
    wake(retryDelay, () => void connect());
    return;
  }
  busy = true;
  let current: NativeConnection | undefined;
  try {
    await profile;
    const port = new NativeConnection(
      () => disconnected(port),
      (msg) => void handleRemoteCommand(port, msg),
    );
    current = channel = port;
    const reply = await port.request({ type: "status" });
    if (!label(reply.agent_id, 128) || !label(reply.agent_name, 128) || reply.type !== "status") {
      port.close();
      return;
    }
    agent = { agent_id: reply.agent_id, agent_name: reply.agent_name };
    retryDelay = 500;
    connection = "unpaired";
    await attach(port);
  } catch {
    current?.close();
  } finally {
    busy = false;
    publish();
  }
}

async function attach(port: NativeConnection) {
  if (!pairing || !agent) return;
  if (pairing.agent_id !== agent.agent_id) {
    connection = "permission_denied";
    return;
  }
  const reply = await port.request({
    type: "attach",
    profile_id: await profile,
    expected_agent_id: pairing.agent_id,
    credential: pairing.credential,
  });
  if (channel !== port) return;
  if (reply.type === "denied") {
    connection = "permission_denied";
    return;
  }
  if (reply.type !== "attached" || !isUuid(reply.generation)) {
    port.close();
    return;
  }
  generation = reply.generation;
  connection = "paired";
  dirty = true;
}

function publish() {
  const port = channel;
  const epoch = generation;
  if (!port || !epoch || busy) return;
  wake(dirty ? 0 : 5_000, () => void reconcile(port, epoch));
}

async function reconcile(port: NativeConnection, epoch: string) {
  if (channel !== port || generation !== epoch || busy) return;
  dirty = false;
  busy = true;
  try {
    const reply = await port.request({ type: "inventory", generation: epoch, tabs: [...grants.values()] });
    if (channel !== port) return;
    if (reply.type === "denied") {
      generation = undefined;
      withdrawAll();
      connection = "permission_denied";
    } else if (reply.type !== "ack") {
      port.close();
    }
  } catch {
    port.close();
  } finally {
    busy = false;
    publish();
  }
}

function originFor(tab: chrome.tabs.Tab): string | undefined {
  if (tab.incognito || tab.status !== "complete" || !tab.url || tab.pendingUrl) return;
  const url = new URL(tab.url);
  if ((url.protocol === "https:" || url.protocol === "http:") && !url.username && !url.password
      && url.origin.length <= 256) return url.origin;
}

async function selectedTab(id?: number) {
  if (id === undefined || !Number.isSafeInteger(id) || id < 0) return;
  try {
    const tab = await chrome.tabs.get(id);
    const origin = tab.active ? originFor(tab) : undefined;
    if (origin) return { id, origin, access: grants.get(id)?.access };
  } catch {
    // A tab closing between query and readback has no authority.
  }
}

function revoke(id: number) {
  tabRevision++;
  if (grants.delete(id)) {
    dirty = true;
    publish();
  }
  if (attached.delete(id)) void detach(id);
}

function withdrawAll() {
  tabRevision++;
  grants.clear();
  for (const id of attached) {
    attached.delete(id);
    void detach(id);
  }
}

async function detach(id: number) {
  changingDebugger.add(id);
  try {
    await chrome.debugger.detach({ tabId: id });
  } catch {
    // Chrome also detaches closed or manually disconnected targets.
  } finally {
    changingDebugger.delete(id);
  }
}

async function grant(command: Extract<PopupCommand, { type: "grant" }>) {
  const epoch = generation;
  const id = command.tab_id;
  if (!epoch || changingDebugger.has(id)
      || (command.access !== "read_only" && command.access !== "interactive")) return false;
  const revision = tabRevision;
  const tab = await selectedTab(id);
  if (!tab || tab.origin !== command.origin || epoch !== generation || revision !== tabRevision
      || changingDebugger.has(id)) return false;
  if (!attached.has(id)) {
    if (grants.size + changingDebugger.size >= TAB_LIMIT) return false;
    changingDebugger.add(id);
    try {
      await chrome.debugger.attach({ tabId: id }, "1.3");
      const current = await selectedTab(id);
      if (current?.origin !== command.origin || revision !== tabRevision || epoch !== generation) {
        await detach(id);
        return false;
      }
      attached.add(id);
    } catch {
      return false;
    } finally {
      changingDebugger.delete(id);
    }
  }
  if (grants.get(id)?.access === command.access) return true;
  grants.set(id, { local_id: crypto.randomUUID(), origin: tab.origin, access: command.access });
  dirty = true;
  publish();
  return true;
}

async function popup(command: PopupCommand): Promise<PopupState | boolean> {
  switch (command.type) {
    case "status":
      return {
        tab: await selectedTab(command.tab_id),
        connection, agent, alias: pairing?.agent_id === agent?.agent_id ? pairing?.alias : undefined,
        shared_count: grants.size,
      };
    case "retry":
      if (!busy) {
        channel?.close();
        void connect();
      }
      return true;
    case "revoke":
      revoke(command.tab_id);
      return true;
    case "revoke_all":
      withdrawAll();
      dirty = true;
      publish();
      return true;
    case "grant":
      return grant(command);
    case "pair":
    case "unpair":
      return changePairing(command);
    default:
      return false;
  }
}

async function changePairing(command: Extract<PopupCommand, { type: "pair" | "unpair" }>) {
  const port = channel;
  if (!port || busy || !agent) return false;
  busy = true;
  try {
    if (command.type === "unpair") {
      const epoch = generation;
      if (!epoch) return false;
      withdrawAll();
      dirty = true;
      const reply = await port.request({ type: "unpair", generation: epoch });
      if (reply.type !== "ack") {
        port.close();
        return false;
      }
      generation = undefined;
      pairing = undefined;
      await chrome.storage.local.remove("paired_agent");
      if (channel === port) connection = "unpaired";
      return true;
    }
    if (generation || command.agent_id !== agent.agent_id
        || !label(command.alias, 64) || !isSecret(command.nonce)) return false;
    const reply = await port.request({
      type: "pair", profile_id: await profile, expected_agent_id: command.agent_id,
      alias: command.alias, nonce: command.nonce,
    });
    if (reply.type === "denied") {
      connection = "permission_denied";
      return false;
    }
    if (reply.type !== "paired" || !isSecret(reply.credential)) {
      port.close();
      return false;
    }
    const record = { agent_id: command.agent_id, alias: command.alias, credential: reply.credential };
    await chrome.storage.local.set({ paired_agent: record });
    pairing = record;
    if (channel === port) await attach(port);
    return connection === "paired";
  } catch {
    port.close();
    return false;
  } finally {
    busy = false;
    publish();
  }
}

async function handleRemoteCommand(port: NativeConnection, message: Record<string, unknown>) {
  const callId = message.call_id;
  const cmdGen = message.generation;
  const command = message.command as ExternalTabCommand | undefined;
  if (!isUuid(callId) || !isUuid(cmdGen) || !command || typeof command !== "object") {
    return;
  }
  const send = (reply: ExternalTabReply) => {
    if (channel !== port || generation !== cmdGen) return;
    port.sendCommandReply({
      type: "command_reply",
      call_id: callId,
      generation: cmdGen,
      reply,
    });
  };
  if (channel !== port || generation !== cmdGen) {
    return;
  }
  const localId = (command as { local_id?: unknown }).local_id;
  if (!isUuid(localId)) {
    send({ kind: "denied", code: "invalid_request", message: "chrome_invalid_tab_id" });
    return;
  }
  let targetTabId: number | undefined;
  let targetGrant: LocalTab | undefined;
  for (const [tabId, grant] of grants.entries()) {
    if (grant.local_id === localId) {
      targetTabId = tabId;
      targetGrant = grant;
      break;
    }
  }
  if (targetTabId === undefined || !targetGrant || !attached.has(targetTabId)) {
    send({ kind: "denied", code: "not_found", message: "chrome_tab_not_authorized" });
    return;
  }
  const reply = await executeTabCommand(targetTabId, targetGrant, command, revoke);
  if ((command.op === "screenshot" || command.op === "snapshot") &&
      (grants.get(targetTabId) !== targetGrant || !attached.has(targetTabId))) {
    send({ kind: "denied", code: "not_found", message: "chrome_tab_not_authorized" });
    return;
  }
  send(reply);
}

chrome.runtime.onMessage.addListener((command: PopupCommand, sender, reply) => {
  if (sender.id !== chrome.runtime.id || sender.url !== POPUP || sender.tab?.incognito
      || !command || typeof command !== "object") return;
  void popup(command).then(reply, () => reply(false));
  return true;
});

chrome.debugger.onDetach.addListener(({ tabId }) => {
  if (tabId === undefined) return;
  attached.delete(tabId);
  revoke(tabId);
});
chrome.tabs.onRemoved.addListener(revoke);
chrome.tabs.onReplaced.addListener((_replacement, removed) => revoke(removed));
chrome.tabs.onUpdated.addListener((id, change) => {
  // Also revoke on same-origin document navigation. Chrome's activeTab access
  // can outlive a document, but the user's grant here is to the current page.
  if (change.status === "loading" || change.url !== undefined) revoke(id);
});

chrome.runtime.onStartup.addListener(() => void connect());
void connect();
