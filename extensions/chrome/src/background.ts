import { executeTabCommand } from "./commands";
import type { ExternalTabCommand, ExternalTabReply } from "./commands";
import {
  isUrlAllowedByAllowlist,
  MAX_ALLOWED_DOMAINS,
  normalizeAllowedDomain,
  normalizeAllowedDomains,
} from "./domainAllowlist";
import { BRIDGE_PROTOCOL_VERSION, isSecret, isUuid, label } from "./messages";
import type { Agent, CompatibilityStatus, Connection, LocalTab, PopupCommand, PopupState } from "./messages";
import { NativeConnection } from "./native";
import {
  deriveStartupManualReloadHint,
  evaluateReloadAttempt,
  LAST_RELOAD_ATTEMPT_KEY,
} from "./reloadGuard";

declare const __NESSION_EXTENSION_VERSION__: string;
declare const __NESSION_COMPATIBLE_VERSION__: string;

const EXTENSION_VERSION = __NESSION_EXTENSION_VERSION__;
const COMPATIBLE_NESSION = __NESSION_COMPATIBLE_VERSION__;

type Pairing = { agent_id: string; alias: string; credential: string };

const POPUP = chrome.runtime.getURL("popup.html");
const TAB_LIMIT = 32;
const OWNED_TAB_LIMIT = 8;
const grants = new Map<number, LocalTab>();
const attached = new Set<number>();
const changingDebugger = new Set<number>();
const mainFrames = new Map<number, string>();
let channel: NativeConnection | undefined;
let agent: Agent | undefined;
let agentVersion: string | undefined;
let agentBridgeProtocolVersion: number | undefined;
let compatibility: CompatibilityStatus = "unknown";
let generation: string | undefined;
let pairing: Pairing | undefined;
let remoteControlEnabled = false;
let defaultProfile = false;
let domainAllowlistEnabled = false;
let allowedDomains: string[] = [];
let connection: Connection = "offline";
let retryDelay = 500;
let timer: ReturnType<typeof setTimeout> | undefined;
let busy = false;
let dirty = false;
let tabRevision = 0;
let reloading = false;
let manualReloadHint: string | undefined;

const profile = initialize();

function isOwned(id: number): boolean {
  return grants.get(id)?.ownership === "owned";
}

function ownedCount(): number {
  let count = 0;
  for (const g of grants.values()) {
    if (g.ownership === "owned") count++;
  }
  return count;
}

async function chromePermissionsReady(): Promise<boolean> {
  try {
    return await chrome.permissions.contains({
      permissions: ["debugger", "nativeMessaging", "storage"],
    });
  } catch {
    return false;
  }
}

function sendCdp<T = Record<string, unknown>>(
  tabId: number,
  method: string,
  params?: Record<string, unknown>,
): Promise<T> {
  return chrome.debugger.sendCommand({ tabId }, method, params) as Promise<T>;
}

function httpOrigin(raw: string): string | undefined {
  try {
    const parsed = new URL(raw);
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || parsed.username || parsed.password) {
      return undefined;
    }
    const origin = parsed.origin;
    return origin !== "null" && origin.length <= 256 ? origin : undefined;
  } catch {
    return undefined;
  }
}

async function waitForMainFrame(
  tabId: number,
  deadlineMs: number,
): Promise<{ id: string; url: string; origin?: string } | undefined> {
  const end = Date.now() + deadlineMs;
  while (Date.now() < end) {
    try {
      const tree = await sendCdp<{
        frameTree?: { frame?: { id?: string; url?: string; securityOrigin?: string } };
      }>(tabId, "Page.getFrameTree");
      const frame = tree.frameTree?.frame;
      const url = frame?.url ?? "";
      if (frame?.id && url && url !== "about:blank") {
        return { id: frame.id, url, origin: httpOrigin(url) };
      }
    } catch {
      return undefined;
    }
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return undefined;
}

async function readOwnedTitle(tabId: number, frameId: string): Promise<string> {
  try {
    const world = await sendCdp<{ executionContextId: number }>(
      tabId,
      "Page.createIsolatedWorld",
      { frameId, worldName: "nession-meta" },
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
    return typeof res.result?.value === "string" ? res.result.value : "";
  } catch {
    return "";
  }
}

async function initialize() {
  await chrome.storage.local.setAccessLevel({ accessLevel: "TRUSTED_CONTEXTS" });
  const stored = await chrome.storage.local.get([
    "installation_id",
    "paired_agent",
    "remote_control_enabled",
    "default_profile",
    "domain_allowlist_enabled",
    "allowed_domains",
    LAST_RELOAD_ATTEMPT_KEY,
  ]);
  manualReloadHint = deriveStartupManualReloadHint(
    stored[LAST_RELOAD_ATTEMPT_KEY],
    EXTENSION_VERSION,
    Date.now(),
  );
  const saved = stored.paired_agent as Partial<Pairing> | undefined;
  if (saved && label(saved.agent_id, 128) && label(saved.alias, 64) && isSecret(saved.credential)) {
    pairing = { agent_id: saved.agent_id, alias: saved.alias, credential: saved.credential };
  }
  remoteControlEnabled = stored.remote_control_enabled === true;
  defaultProfile = remoteControlEnabled && stored.default_profile === true;
  domainAllowlistEnabled = stored.domain_allowlist_enabled === true;
  allowedDomains = normalizeAllowedDomains(stored.allowed_domains as unknown[]);
  if (isUuid(stored.installation_id)) return stored.installation_id;
  const id = crypto.randomUUID();
  await chrome.storage.local.set({ installation_id: id });
  return id;
}

function wake(delay: number, task: () => void) {
  clearTimeout(timer);
  timer = setTimeout(task, delay);
}

function evaluateCompatibility(reply: Record<string, unknown>, requireExplicit: boolean): CompatibilityStatus {
  if (typeof reply.agent_version === "string" && label(reply.agent_version, 64)) {
    agentVersion = reply.agent_version;
  }
  if (typeof reply.bridge_protocol_version === "number" && Number.isInteger(reply.bridge_protocol_version)) {
    agentBridgeProtocolVersion = reply.bridge_protocol_version;
  }
  if (reply.compatible === false) return "upgrade_required";
  if (agentBridgeProtocolVersion !== undefined && agentBridgeProtocolVersion !== BRIDGE_PROTOCOL_VERSION) {
    return "upgrade_required";
  }
  if (agentVersion !== undefined && agentVersion !== COMPATIBLE_NESSION) {
    return "upgrade_required";
  }
  if (reply.compatible === true) return "compatible";
  if (agentBridgeProtocolVersion === BRIDGE_PROTOCOL_VERSION && agentVersion === COMPATIBLE_NESSION) {
    return "compatible";
  }
  if (requireExplicit) return "upgrade_required";
  return compatibility;
}

function disconnected(lost: NativeConnection) {
  if (channel !== lost) return;
  channel = undefined;
  generation = undefined;
  agent = undefined;
  agentVersion = undefined;
  agentBridgeProtocolVersion = undefined;
  compatibility = "unknown";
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
      (msg) => void handleReloadExtension(port, msg),
    );
    current = channel = port;
    const reply = await port.request({ type: "status" });
    if (!label(reply.agent_id, 128) || !label(reply.agent_name, 128) || reply.type !== "status") {
      port.close();
      return;
    }
    agent = { agent_id: reply.agent_id, agent_name: reply.agent_name };
    agentVersion = undefined;
    agentBridgeProtocolVersion = undefined;
    compatibility = evaluateCompatibility(reply, true);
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
    remote_control_supported: true,
    remote_control_enabled: remoteControlEnabled,
    chrome_permissions_ready: await chromePermissionsReady(),
    default_profile: defaultProfile,
    domain_allowlist_enabled: domainAllowlistEnabled,
    allowed_domains: [...allowedDomains],
    bridge_protocol_version: BRIDGE_PROTOCOL_VERSION,
    compatible_nession: COMPATIBLE_NESSION,
    extension_version: EXTENSION_VERSION,
    supports_extension_reload: true,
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
  compatibility = evaluateCompatibility(reply, true);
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
    const reply = await port.request({
      type: "inventory",
      generation: epoch,
      tabs: [...grants.values()],
      remote_control_enabled: remoteControlEnabled,
      chrome_permissions_ready: await chromePermissionsReady(),
      default_profile: defaultProfile,
      domain_allowlist_enabled: domainAllowlistEnabled,
      allowed_domains: [...allowedDomains],
      bridge_protocol_version: BRIDGE_PROTOCOL_VERSION,
      compatible_nession: COMPATIBLE_NESSION,
      extension_version: EXTENSION_VERSION,
      supports_extension_reload: true,
    });
    if (channel !== port) return;
    if (reply.type === "denied") {
      generation = undefined;
      withdrawAll();
      connection = "permission_denied";
    } else if (reply.type !== "ack") {
      port.close();
    } else {
      compatibility = evaluateCompatibility(reply, false);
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
  mainFrames.delete(id);
  if (grants.delete(id)) {
    dirty = true;
    publish();
  }
  if (attached.delete(id)) void detach(id);
}

function revokeOwnedTabs() {
  for (const [id, entry] of [...grants.entries()]) {
    if (entry.ownership === "owned") revoke(id);
  }
}

function revokeDisallowedOwnedTabs() {
  if (!domainAllowlistEnabled) return;
  for (const [id, entry] of [...grants.entries()]) {
    if (entry.ownership === "owned" && !isUrlAllowedByAllowlist(entry.origin, true, allowedDomains)) {
      revoke(id);
    }
  }
}

function withdrawAll(): Promise<void> {
  tabRevision++;
  grants.clear();
  mainFrames.clear();
  const tasks: Promise<void>[] = [];
  for (const id of attached) {
    attached.delete(id);
    tasks.push(detach(id));
  }
  return Promise.allSettled(tasks).then(() => {});
}

async function handleReloadExtension(port: NativeConnection, message: Record<string, unknown>) {
  if (channel !== port || reloading) return;
  let stored: Record<string, unknown>;
  try {
    stored = await chrome.storage.local.get(LAST_RELOAD_ATTEMPT_KEY);
  } catch {
    return;
  }
  if (channel !== port || reloading) return;
  const decision = evaluateReloadAttempt({
    message,
    currentExtensionId: chrome.runtime.id,
    currentVersion: EXTENSION_VERSION,
    previous: stored[LAST_RELOAD_ATTEMPT_KEY],
    nowMs: Date.now(),
  });
  if (!decision.allow) {
    if (decision.manualHint) {
      manualReloadHint = decision.manualHint;
    }
    return;
  }
  reloading = true;
  try {
    await chrome.storage.local.set({ [LAST_RELOAD_ATTEMPT_KEY]: decision.record });
    await Promise.race([
      withdrawAll(),
      new Promise<void>((resolve) => setTimeout(resolve, 500)),
    ]);
    chrome.runtime.reload();
  } catch {
    reloading = false;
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
  grants.set(id, { local_id: crypto.randomUUID(), origin: tab.origin, access: command.access, ownership: "manual" });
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
        owned_count: ownedCount(),
        remote_control_enabled: remoteControlEnabled,
        chrome_permissions_ready: await chromePermissionsReady(),
        default_profile: defaultProfile,
        domain_allowlist_enabled: domainAllowlistEnabled,
        allowed_domains: [...allowedDomains],
        extension_version: EXTENSION_VERSION,
        compatible_nession: COMPATIBLE_NESSION,
        bridge_protocol_version: BRIDGE_PROTOCOL_VERSION,
        agent_version: agentVersion,
        agent_bridge_protocol_version: agentBridgeProtocolVersion,
        compatibility,
        manual_reload_hint: manualReloadHint,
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
    case "set_remote_control": {
      const enabled = command.enabled === true;
      remoteControlEnabled = enabled;
      if (!enabled) {
        defaultProfile = false;
        revokeOwnedTabs();
      }
      await chrome.storage.local.set({
        remote_control_enabled: remoteControlEnabled,
        default_profile: defaultProfile,
      });
      dirty = true;
      publish();
      return true;
    }
    case "set_default_profile": {
      if (command.enabled === true && !remoteControlEnabled) return false;
      defaultProfile = command.enabled === true;
      await chrome.storage.local.set({ default_profile: defaultProfile });
      dirty = true;
      publish();
      return true;
    }
    case "set_domain_allowlist_enabled": {
      const enabled = command.enabled === true;
      domainAllowlistEnabled = enabled;
      if (enabled) revokeDisallowedOwnedTabs();
      await chrome.storage.local.set({ domain_allowlist_enabled: domainAllowlistEnabled });
      dirty = true;
      publish();
      return true;
    }
    case "add_allowed_domain": {
      const normalized = normalizeAllowedDomain(command.domain);
      if (!normalized) return false;
      if (allowedDomains.includes(normalized)) return true;
      if (allowedDomains.length >= MAX_ALLOWED_DOMAINS) return false;
      allowedDomains = [...allowedDomains, normalized];
      await chrome.storage.local.set({ allowed_domains: allowedDomains });
      dirty = true;
      publish();
      return true;
    }
    case "remove_allowed_domain": {
      const normalized = normalizeAllowedDomain(command.domain);
      if (!normalized) return false;
      const next = allowedDomains.filter((d) => d !== normalized);
      if (next.length === allowedDomains.length) return true;
      allowedDomains = next;
      revokeDisallowedOwnedTabs();
      await chrome.storage.local.set({ allowed_domains: allowedDomains });
      dirty = true;
      publish();
      return true;
    }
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

async function openOwnedTab(
  cmdGen: string,
  port: NativeConnection,
  command: Extract<ExternalTabCommand, { op: "open_owned_tab" }>,
): Promise<ExternalTabReply> {
  if (!isUuid(command.local_id)) {
    return { kind: "denied", code: "invalid_request", message: "chrome_invalid_tab_id" };
  }
  if (compatibility === "upgrade_required") {
    return { kind: "denied", code: "unsupported", message: "chrome_extension_upgrade_required" };
  }
  if (!remoteControlEnabled) {
    return { kind: "denied", code: "permission_denied", message: "chrome_remote_control_disabled" };
  }
  if (!await chromePermissionsReady()) {
    return { kind: "denied", code: "permission_denied", message: "local_setup_required" };
  }
  if (command.access !== "read_only" && command.access !== "interactive") {
    return { kind: "denied", code: "invalid_request", message: "chrome_invalid_access" };
  }
  const initialOrigin = httpOrigin(command.url);
  if (!initialOrigin) {
    return { kind: "denied", code: "permission_denied", message: "chrome_forbidden_url_scheme" };
  }
  if (!isUrlAllowedByAllowlist(command.url, domainAllowlistEnabled, allowedDomains)) {
    return { kind: "denied", code: "permission_denied", message: "chrome_domain_not_allowed" };
  }
  if (ownedCount() >= OWNED_TAB_LIMIT || grants.size + changingDebugger.size >= TAB_LIMIT) {
    return { kind: "denied", code: "quota_exceeded", message: "chrome_tab_limit_reached" };
  }
  let tabId: number | undefined;
  try {
    const created = await chrome.tabs.create({ url: command.url, active: false });
    if (created.id === undefined || created.incognito) {
      if (created.id !== undefined) await chrome.tabs.remove(created.id).catch(() => {});
      return { kind: "denied", code: "permission_denied", message: "chrome_tab_not_allowed" };
    }
    tabId = created.id;
    changingDebugger.add(tabId);
    await chrome.debugger.attach({ tabId }, "1.3");
    if (channel !== port || generation !== cmdGen || !remoteControlEnabled) {
      await detach(tabId);
      await chrome.tabs.remove(tabId).catch(() => {});
      return { kind: "denied", code: "stale", message: "chrome_generation_changed" };
    }
    await sendCdp(tabId, "Page.enable");
    const frame = await waitForMainFrame(tabId, 2_500);
    if (!frame || !frame.origin) {
      await detach(tabId);
      await chrome.tabs.remove(tabId).catch(() => {});
      return { kind: "denied", code: "permission_denied", message: "chrome_forbidden_url_scheme" };
    }
    if (!isUrlAllowedByAllowlist(frame.url, domainAllowlistEnabled, allowedDomains)) {
      await detach(tabId);
      await chrome.tabs.remove(tabId).catch(() => {});
      return { kind: "denied", code: "permission_denied", message: "chrome_domain_not_allowed" };
    }
    if (channel !== port || generation !== cmdGen || !remoteControlEnabled) {
      await detach(tabId);
      await chrome.tabs.remove(tabId).catch(() => {});
      return { kind: "denied", code: "stale", message: "chrome_generation_changed" };
    }
    attached.add(tabId);
    mainFrames.set(tabId, frame.id);
    grants.set(tabId, {
      local_id: command.local_id,
      origin: frame.origin,
      access: command.access,
      ownership: "owned",
    });
    dirty = true;
    publish();
    const title = await readOwnedTitle(tabId, frame.id);
    return {
      kind: "owned_tab_opened",
      url: frame.url,
      origin: frame.origin,
      title,
    };
  } catch {
    if (tabId !== undefined) {
      attached.delete(tabId);
      mainFrames.delete(tabId);
      grants.delete(tabId);
      await detach(tabId);
      await chrome.tabs.remove(tabId).catch(() => {});
    }
    return { kind: "denied", code: "unavailable", message: "chrome_extension_command_failed" };
  } finally {
    if (tabId !== undefined) changingDebugger.delete(tabId);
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
  if (command.op === "open_owned_tab") {
    send(await openOwnedTab(cmdGen, port, command));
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
  if (command.op === "close_owned_tab") {
    if (targetTabId === undefined || !targetGrant) {
      send({ kind: "owned_tab_closed", closed: false });
      return;
    }
    if (targetGrant.ownership !== "owned") {
      send({ kind: "denied", code: "permission_denied", message: "chrome_manual_tab_close_forbidden" });
      return;
    }
    revoke(targetTabId);
    await chrome.tabs.remove(targetTabId).catch(() => {});
    send({ kind: "owned_tab_closed", closed: true });
    return;
  }
  if (targetTabId === undefined || !targetGrant || !attached.has(targetTabId)) {
    send({ kind: "denied", code: "not_found", message: "chrome_tab_not_authorized" });
    return;
  }
  const reply = await executeTabCommand(
    targetTabId,
    targetGrant,
    command,
    revoke,
    { enabled: domainAllowlistEnabled, domains: allowedDomains },
    (updatedTabId, newOrigin) => {
      const current = grants.get(updatedTabId);
      if (current && current.ownership === "owned") {
        current.origin = newOrigin;
        dirty = true;
        publish();
      }
    },
  );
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
chrome.debugger.onEvent.addListener((source, method, params) => {
  if (method !== "Page.frameNavigated" || source.tabId === undefined) return;
  const entry = grants.get(source.tabId);
  if (!entry || entry.ownership !== "owned") return;
  const frame = (params as { frame?: { id?: string; parentId?: string; url?: string; securityOrigin?: string } } | undefined)?.frame;
  if (!frame || frame.parentId) return;
  const expectedFrame = mainFrames.get(source.tabId);
  if (expectedFrame && frame.id && frame.id !== expectedFrame) {
    revoke(source.tabId);
    return;
  }
  const origin = frame.url ? httpOrigin(frame.url) : frame.securityOrigin;
  if (!origin) {
    revoke(source.tabId);
    return;
  }
  const urlToCheck = frame.url ?? origin;
  if (domainAllowlistEnabled && !isUrlAllowedByAllowlist(urlToCheck, true, allowedDomains)) {
    revoke(source.tabId);
    return;
  }
  if (entry.origin !== origin) {
    entry.origin = origin;
    dirty = true;
    publish();
  }
});
chrome.tabs.onRemoved.addListener(revoke);
chrome.tabs.onReplaced.addListener((_replacement, removed) => revoke(removed));
chrome.tabs.onUpdated.addListener((id, change) => {
  // Manual tabs are revoked on same-origin document navigation because the
  // user's grant is to the current page. Owned background tabs stay governed
  // by CDP Page.frameNavigated origin-drift detection above.
  if (isOwned(id)) return;
  if (change.status === "loading" || change.url !== undefined) revoke(id);
});

chrome.runtime.onStartup.addListener(() => void connect());
void connect();
