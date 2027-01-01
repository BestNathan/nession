import type { Access, PopupCommand, PopupState } from "./messages";

function element<T extends HTMLElement>(id: string) {
  return document.getElementById(id) as T;
}

const connection = element("connection");
const versionMeta = element("version-meta");
const compatibilityWarning = element("compatibility-warning");
const agent = element("agent");
const retry = element<HTMLButtonElement>("retry");
const pairing = element<HTMLFormElement>("pairing");
const sharing = element("sharing");
const origin = element("origin");
const access = element<HTMLSelectElement>("access");
const revoke = element<HTMLButtonElement>("revoke");
const remoteOptIn = element<HTMLInputElement>("remote-opt-in");
const defaultProfile = element<HTMLInputElement>("default-profile");
const domainAllowlistEnabled = element<HTMLInputElement>("domain-allowlist-enabled");
const domainAllowlistSection = element("domain-allowlist-section");
const domainAddForm = element<HTMLFormElement>("domain-add-form");
const domainInput = element<HTMLInputElement>("domain-input");
const domainAddBtn = element<HTMLButtonElement>("domain-add-btn");
const domainEmpty = element("domain-empty");
const domainList = element<HTMLUListElement>("domain-list");
const remoteStatus = element("remote-status");
const nonce = element<HTMLInputElement>("nonce");
const result = element("result");
let state: PopupState | undefined;
let busy = false;
let refreshing = false;
let renderedDomainsKey = "";

function renderDomains(domains: string[]) {
  const key = domains.join("\0");
  if (key === renderedDomainsKey) return;
  renderedDomainsKey = key;
  domainEmpty.hidden = domains.length > 0;
  domainList.replaceChildren(
    ...domains.map((domain) => {
      const li = document.createElement("li");
      li.className = "domain-item";
      const label = document.createElement("span");
      label.textContent = domain;
      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.textContent = "Remove";
      removeBtn.setAttribute("aria-label", `Remove ${domain}`);
      removeBtn.addEventListener("click", () => {
        void submit({ type: "remove_allowed_domain", domain }, "Could not remove domain.");
      });
      li.append(label, removeBtn);
      return li;
    }),
  );
}

async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    const reply = await chrome.runtime.sendMessage<PopupCommand, PopupState>({ type: "status", tab_id: tab?.id });
    if (!reply) return;
    state = reply;
    const extVer = reply.extension_version || "unknown";
    const compatText = reply.compatibility === "compatible"
      ? `Compatible with Agent v${reply.agent_version ?? reply.compatible_nession}`
      : reply.compatibility === "upgrade_required"
        ? `Incompatible with Agent ${reply.agent_version ? `v${reply.agent_version}` : "(older version)"}`
        : "Agent version not connected";
    versionMeta.textContent = `Extension v${extVer} · ${compatText}`;
    if (reply.compatibility === "upgrade_required" && reply.manual_reload_hint) {
      compatibilityWarning.hidden = false;
      compatibilityWarning.textContent = `${reply.manual_reload_hint} Or run \`nession chrome upgrade\`, then click Reload in chrome://extensions.`;
    } else if (reply.compatibility === "upgrade_required") {
      compatibilityWarning.hidden = false;
      compatibilityWarning.textContent = "Upgrade required: extension and Agent protocol versions do not match. Run `nession chrome upgrade`, then click Reload in chrome://extensions.";
    } else if (reply.manual_reload_hint) {
      compatibilityWarning.hidden = false;
      compatibilityWarning.textContent = reply.manual_reload_hint;
    } else {
      compatibilityWarning.hidden = true;
      compatibilityWarning.textContent = "";
    }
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
    domainAllowlistEnabled.disabled = busy || !reply.remote_control_enabled;
    domainAllowlistEnabled.checked = Boolean(reply.domain_allowlist_enabled);
    domainAllowlistSection.hidden = !reply.remote_control_enabled || !reply.domain_allowlist_enabled;
    domainInput.disabled = busy;
    domainAddBtn.disabled = busy;
    renderDomains(Array.isArray(reply.allowed_domains) ? reply.allowed_domains : []);
    if (reply.compatibility === "upgrade_required") {
      remoteStatus.textContent = "Upgrade required: remote background access paused until extension and Agent versions match.";
    } else if (!reply.chrome_permissions_ready) {
      remoteStatus.textContent = "Local setup required: Chrome permissions missing.";
    } else if (reply.remote_control_enabled) {
      const mode = reply.domain_allowlist_enabled
        ? `Allowed domains: ${reply.allowed_domains.length}`
        : "All http/https domains allowed";
      remoteStatus.textContent = `Remote background access enabled · Owned tabs: ${reply.owned_count} · ${mode}`;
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
  if (busy) return false;
  busy = true;
  result.textContent = "";
  let ok = false;
  try {
    ok = Boolean(await chrome.runtime.sendMessage(command));
    if (!ok) result.textContent = failure;
  } catch {
    result.textContent = failure;
  } finally {
    busy = false;
    await refresh();
  }
  return ok;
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
domainAllowlistEnabled.addEventListener("change", () => {
  void submit(
    { type: "set_domain_allowlist_enabled", enabled: domainAllowlistEnabled.checked },
    "Could not update domain allowlist setting.",
  );
});
domainAddForm.addEventListener("submit", (event) => {
  event.preventDefault();
  const domain = domainInput.value.trim();
  if (!domain || busy) return;
  void submit(
    { type: "add_allowed_domain", domain },
    "Enter a valid domain (e.g. github.com) or IP address (max 128 entries).",
  ).then((ok) => {
    if (ok) domainInput.value = "";
  });
});
element("unpair").addEventListener("click", () => void submit({ type: "unpair" }, "Could not unpair. Reconnect to the local Agent and try again."));

void refresh();
setInterval(() => void refresh(), 500);
