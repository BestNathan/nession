export const BRIDGE_PROTOCOL_VERSION = 2;

export type Access = "read_only" | "interactive";
export type TabOwnership = "manual" | "owned";
export type Agent = { agent_id: string; agent_name: string };
export type Connection = "offline" | "unpaired" | "paired" | "permission_denied";
export type CompatibilityStatus = "unknown" | "compatible" | "upgrade_required";
export type PopupState = {
  connection: Connection;
  agent?: Agent;
  alias?: string;
  tab?: { id: number; origin: string; access?: Access };
  shared_count: number;
  owned_count: number;
  remote_control_enabled: boolean;
  chrome_permissions_ready: boolean;
  default_profile: boolean;
  domain_allowlist_enabled: boolean;
  allowed_domains: string[];
  extension_version: string;
  compatible_nession: string;
  bridge_protocol_version: number;
  agent_version?: string;
  agent_bridge_protocol_version?: number;
  compatibility: CompatibilityStatus;
  manual_reload_hint?: string;
};
export type PopupCommand =
  | { type: "status"; tab_id?: number }
  | { type: "retry" }
  | { type: "pair"; nonce: string; alias: string; agent_id: string }
  | { type: "grant"; tab_id: number; origin: string; access: Access }
  | { type: "revoke"; tab_id: number }
  | { type: "revoke_all" }
  | { type: "set_remote_control"; enabled: boolean }
  | { type: "set_default_profile"; enabled: boolean }
  | { type: "set_domain_allowlist_enabled"; enabled: boolean }
  | { type: "add_allowed_domain"; domain: string }
  | { type: "remove_allowed_domain"; domain: string }
  | { type: "unpair" };

export type LocalTab = { local_id: string; origin: string; access: Access; ownership?: TabOwnership };
export type NativeRequest =
  | { type: "status" }
  | { type: "pair"; profile_id: string; expected_agent_id: string; nonce: string; alias: string }
  | {
      type: "attach";
      profile_id: string;
      expected_agent_id: string;
      credential: string;
      remote_control_supported?: boolean;
      remote_control_enabled?: boolean;
      chrome_permissions_ready?: boolean;
      default_profile?: boolean;
      domain_allowlist_enabled?: boolean;
      allowed_domains?: string[];
      bridge_protocol_version?: number;
      compatible_nession?: string;
      extension_version?: string;
      supports_extension_reload?: boolean;
    }
  | {
      type: "inventory";
      generation: string;
      tabs: LocalTab[];
      remote_control_enabled?: boolean;
      chrome_permissions_ready?: boolean;
      default_profile?: boolean;
      domain_allowlist_enabled?: boolean;
      allowed_domains?: string[];
      bridge_protocol_version?: number;
      compatible_nession?: string;
      extension_version?: string;
      supports_extension_reload?: boolean;
    }
  | { type: "unpair"; generation: string };

export function isSecret(value: unknown): value is string {
  return typeof value === "string" && /^[A-Za-z0-9_-]{22,128}$/.test(value);
}

export function label(value: unknown, size: number): value is string {
  return typeof value === "string" && value.trim().length > 0
    && new TextEncoder().encode(value).length <= size && !/\p{Cc}/u.test(value);
}

export function isUuid(value: unknown): value is string {
  return typeof value === "string"
    && /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(value)
    && value !== "00000000-0000-0000-0000-000000000000";
}
