//! `nession profile credential set <name> [--stdin]` — store/rotate the
//! endpoint-bound credential through prompt or stdin only.

use anyhow::Result;

use crate::profile::{credential, store, CredentialBackendKind};

pub async fn run(name: &str, stdin: bool) -> Result<()> {
    let loc = super::super::location()?;
    super::super::ensure_writable(&loc)?;

    // The profile must exist before any secret is read. The transactional
    // owner re-checks under the store lock; this is only early guidance.
    let file = store::load(&loc)?.ok_or_else(|| {
        anyhow::anyhow!(
            "unknown profile {name:?}: no client connection store at {}",
            loc.config_path().display()
        )
    })?;
    let entry = file.profiles.get(name).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown profile {name:?}; run `nession profile list` to see the stored profiles"
        )
    })?;
    let endpoint = entry.server_url.clone();

    let token = credential::read_secret(name, stdin).await?;
    let choice = credential::BackendChoice::from_env()?;
    let outcome = credential::set_for_profile(&loc, name, &token, choice).await?;

    if choice == credential::BackendChoice::Auto && outcome.kind == CredentialBackendKind::File {
        eprintln!(
            "note: no OS credential store is available; using the private file fallback (0600) \
             under the installation home."
        );
    }
    let verb = if outcome.rotated { "Rotated" } else { "Stored" };
    println!(
        "{verb} the credential for profile '{name}' (bound to {}; backend: {}; verified by \
         readback).",
        crate::profile::canonical_endpoint(&endpoint),
        outcome.kind.label()
    );
    Ok(())
}
