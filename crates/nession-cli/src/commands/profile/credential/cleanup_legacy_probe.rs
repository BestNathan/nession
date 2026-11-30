//! `nession profile credential cleanup-legacy-probe [--yes]` — inspect or
//! delete the reserved availability-probe entry left by the pre-fix Keychain
//! write bug (#4791).
//!
//! The probe entry is never read into a profile, never migrated and never
//! printed. Only the explicitly confirmed probe account is deleted; profile
//! metadata, selection and every other credential account are untouched.

use anyhow::Result;

use crate::profile::credential;

pub async fn run(confirm: bool) -> Result<()> {
    let loc = super::super::location()?;
    super::super::ensure_writable(&loc)?;
    let report = credential::cleanup_legacy_probe(&loc, confirm).await?;

    if !report.available {
        println!(
            "No OS credential store is available in this session; there is no reserved probe \
             entry to clean. Affected profiles can still be reconfigured with `nession profile \
             credential set <name>`."
        );
        return Ok(());
    }
    if !report.present {
        println!("No legacy availability-probe credential entry is present; nothing to delete.");
        return Ok(());
    }
    if report.deleted {
        println!("Deleted the reserved legacy availability-probe credential entry.");
    } else {
        println!(
            "A legacy availability-probe credential entry is present in the OS credential \
             store."
        );
        println!("  It is never used as a profile credential and is not migrated automatically.");
    }
    if !report.keychain_profiles.is_empty() {
        println!(
            "  Profiles that record a keychain credential and may need their token re-entered:"
        );
        for profile in &report.keychain_profiles {
            println!("    nession profile credential set {profile}");
        }
    }
    if !report.deleted {
        println!(
            "  Re-run with --yes to delete the reserved entry. Profile metadata, selection and \
             other credentials are not touched."
        );
    }
    Ok(())
}
