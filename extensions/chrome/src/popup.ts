import type { Access, PopupCommand, PopupState } from "./messages";

function element<T extends HTMLElement>(id: string) {
  return document.getElementById(id) as T;
}

const connection = element("connection");
const agent = element("agent");
const retry = element<HTMLButtonElement>("retry");
const pairing = element<HTMLFormElement>("pairing");
const sharing = element("sharing");
const origin = element("origin");
const access = element<HTMLSelectElement>("access");
const revoke = element<HTMLButtonElement>("revoke");
const remoteOptIn = element<HTMLInputElement>("remote-opt-in");
const defaultProfile = element<HTMLInputElement>("default-profile");
const remoteStatus = element("remote-status");
const nonce = element<HTMLInputElement>("nonce");
const result = element("result");
let state: PopupState | undefined;
let busy = false;
let refreshing = false;

async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    const reply = await chrome.runtime.sendMessage<PopupCommand, PopupState>({ type: "status", tab_id: tab?.id });
    if (!reply) return;
    state = reply;
    connection.textContent = {
      offline: "Local Agent offline. Start the Agent and check the Chrome bridge installation.",
      unpaired: "This profile is ready to pair.",
      paired: "Profile paired.",
      permission_denied: "The local Agent denied permission. Check the pairing and try again.",
    }[reply.connection];
    retry.hidden = reply.connection !== "offline" && reply.connection !== "permission_denied";
    agent.hidden = !reply.agent;
    agent.textContent = reply.agent ? [reply.agent.agent_name, reply.alias].filter(Boolean).join(" · ") : "";
    pairing.hidden = !reply.agent || reply.connection === "paired";
    sharing.hidden = reply.connection !== "paired";
    origin.textContent = reply.tab?.origin ?? "This page cannot be shared.";
    access.disabled = busy || !reply.tab;
    access.value = reply.tab?.access ?? "not_shared";
    remoteOptIn.disabled = busy;
    remoteOptIn.checked = Boolean(reply.remote_control_enabled);
    defaultProfile.disabled = busy || !reply.remote_control_enabled;
    defaultProfile.checked = Boolean(reply.default_profile);
    if (!reply.chrome_permissions_ready) {
      remoteStatus.textContent = "Local setup required: Chrome permissions missing.";
    } else if (reply.remote_control_enabled) {
      remoteStatus.textContent = `Remote background access enabled · Owned tabs: ${reply.owned_count}`;
    } else {
      remoteStatus.textContent = "Manual sharing only. Remote background tabs disabled.";
    }
    revoke.disabled = busy || reply.shared_count === 0;
  } catch {
    connection.textContent = "Chrome sharing unavailable. Reopen the popup to try again.";
  } finally {
    refreshing = false;
  }
}

async function submit(command: PopupCommand, failure: string) {
  if (busy) return;
  busy = true;
  result.textContent = "";
  try {
    if (!await chrome.runtime.sendMessage(command)) result.textContent = failure;
  } catch {
    result.textContent = failure;
  } finally {
    busy = false;
    await refresh();
  }
}

retry.addEventListener("click", () => void submit({ type: "retry" }, "Could not reconnect."));
pairing.addEventListener("submit", (event) => {
  event.preventDefault();
  if (!state?.agent || busy) return;
  const code = nonce.value.trim();
  nonce.value = "";
  void submit({
    type: "pair", agent_id: state.agent.agent_id, nonce: code,
    alias: element<HTMLInputElement>("alias").value.trim(),
  }, "Pairing failed. Check the code on the local Agent and try again.");
});
access.addEventListener("change", () => {
  const tab = state?.tab;
  if (!tab) return;
  const command: PopupCommand = access.value === "not_shared"
    ? { type: "revoke", tab_id: tab.id }
    : { type: "grant", tab_id: tab.id, origin: tab.origin, access: access.value as Access };
  void submit(command, "Chrome could not grant access. Check the tab and any active debugger, then retry.");
});
revoke.addEventListener("click", () => void submit({ type: "revoke_all" }, "Could not revoke tab access."));
remoteOptIn.addEventListener("change", () => {
  void submit(
    { type: "set_remote_control", enabled: remoteOptIn.checked },
    "Could not update remote browser access setting.",
  );
});
defaultProfile.addEventListener("change", () => {
  void submit(
    { type: "set_default_profile", enabled: defaultProfile.checked },
    "Could not update default profile setting.",
  );
});
element("unpair").addEventListener("click", () => void submit({ type: "unpair" }, "Could not unpair. Reconnect to the local Agent and try again."));

void refresh();
setInterval(() => void refresh(), 500);
