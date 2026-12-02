# Troubleshooting (`nession-agy`)

## `availability: absent` vs `unobservable` vs `unsupported`

- **`absent`**: `agy` was not found in the Session's observed `PATH`. This is normal when AGY is not installed in that Session/Sandbox.
- **`unobservable`**: The Agent could not observe the Session's `PATH`/`HOME` (e.g., Session ended or tmux env unavailable). Nession refuses to fall back to the Agent daemon's `PATH`/`HOME`.
- **`unsupported`**: `agy` exists, but the probed subcommand/flag or table format is not supported by that version.

## Binding is `unbound`, `stale`, or `ambiguous`

- **`unbound`**: No authoritative Hook evidence has been observed for this Session instance. Authorized history browsing (`nession_agy_list_conversations`, `nession_agy_get_conversation`) may still work, but live controls stay disabled.
- **`stale`**: Hook evidence belongs to a prior Session instance, an exited process, or a reused PID (`start_time_ms` mismatch).
- **`ambiguous`**: Multiple live `agy` processes/conversations exist in one Session without unique PID correlation. Fails closed rather than guessing.

## `state: stale_cursor` (`reload_required: true`)

The underlying transcript was truncated, rewritten in place, compacted, or replaced since the cursor was issued. Re-read from `cursor: null` to obtain a fresh coherent snapshot and generation.
