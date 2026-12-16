//! Pairings belong to one Agent in its host-allocated Chrome extension root.
//! The Agent owns a single store and serializes approval, authentication and
//! revocation through it. The browser transport cannot issue approval codes.

use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const MAX_PROFILES: usize = 64;
const MAX_STORE_SIZE: u64 = 32 * 1024;
const APPROVAL_TTL: Duration = Duration::from_secs(120);
const CREDENTIAL_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_APPROVAL_ATTEMPTS: u8 = 8;

struct Approval {
    digest: [u8; 32],
    expires: Instant,
    attempts: u8,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    alias: String,
    credential_digest: [u8; 32],
    expires: u64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Records {
    agent_id: String,
    profiles: BTreeMap<Uuid, Profile>,
}

pub struct Pairings {
    path: PathBuf,
    records: Records,
    approval: Option<Approval>,
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

fn seconds(time: SystemTime) -> io::Result<u64> {
    Ok(time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?
        .as_secs())
}

fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret).into()
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Pairings {
    /// The directory must be the existing, private Chrome ExtensionContext
    /// root. No fallback directory, profile scan or implicit enrollment.
    pub fn open(root: &Path, agent_id: String) -> io::Result<Self> {
        let directory = root.symlink_metadata()?;
        if root.canonicalize()? != root
            || !directory.is_dir()
            || directory.uid() != Uid::effective().as_raw()
            || directory.mode() & 0o777 != 0o700
            || agent_id.trim().is_empty()
            || agent_id.len() > 128
            || agent_id.chars().any(char::is_control)
        {
            return Err(invalid());
        }

        let path = root.join("extension-pairings.json");
        let records = match path.symlink_metadata() {
            Ok(metadata) => {
                if !metadata.is_file()
                    || metadata.uid() != directory.uid()
                    || metadata.mode() & 0o777 != 0o600
                    || metadata.len() > MAX_STORE_SIZE
                {
                    return Err(invalid());
                }
                let mut bytes = Vec::new();
                File::open(&path)?
                    .take(MAX_STORE_SIZE + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_STORE_SIZE {
                    return Err(invalid());
                }
                let records: Records = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                if records.agent_id != agent_id || records.profiles.len() > MAX_PROFILES {
                    return Err(invalid());
                }
                records
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Records {
                agent_id,
                profiles: BTreeMap::new(),
            },
            Err(error) => return Err(error),
        };
        Ok(Self {
            path,
            records,
            approval: None,
        })
    }

    /// Call from the Agent's explicitly authorized, local approval path.
    /// Issuing another code cancels the previous outstanding approval.
    pub fn approve(&mut self) -> String {
        let nonce = secret();
        self.approval = Some(Approval {
            digest: digest(&nonce),
            expires: Instant::now() + APPROVAL_TTL,
            attempts: MAX_APPROVAL_ATTEMPTS,
        });
        nonce
    }

    /// Redeem once for the selected Agent and profile. Pairing again rotates
    /// the profile credential. Approval is consumed before persistence so an I/O error cannot make
    /// the code reusable.
    pub fn redeem(
        &mut self,
        expected_agent: &str,
        profile: Uuid,
        nonce: &str,
        alias: String,
    ) -> io::Result<Option<String>> {
        if expected_agent != self.records.agent_id || profile.is_nil() || nonce.len() != 64 {
            return Ok(None);
        }
        let Some(approval) = self.approval.as_mut() else {
            return Ok(None);
        };
        if Instant::now() >= approval.expires || approval.attempts == 0 {
            self.approval = None;
            return Ok(None);
        }
        approval.attempts -= 1;
        if !bool::from(approval.digest.ct_eq(&digest(nonce))) {
            return Ok(None);
        }
        self.approval = None;
        let now = SystemTime::now();
        let mut next = self.records.clone();
        let now_secs = seconds(now)?;
        next.profiles.retain(|_, record| record.expires > now_secs);
        if !next.profiles.contains_key(&profile) && next.profiles.len() >= MAX_PROFILES {
            return Ok(None);
        }
        let credential = secret();
        next.profiles.insert(
            profile,
            Profile {
                alias,
                credential_digest: digest(&credential),
                expires: seconds(now + CREDENTIAL_TTL)?,
            },
        );
        self.commit(next)?;
        Ok(Some(credential))
    }

    pub fn authenticates(&self, expected_agent: &str, profile: Uuid, credential: &str) -> bool {
        expected_agent == self.records.agent_id
            && credential.len() == 64
            && self.records.profiles.get(&profile).is_some_and(|record| {
                seconds(SystemTime::now()).is_ok_and(|now| now < record.expires)
                    && bool::from(record.credential_digest.ct_eq(&digest(credential)))
            })
    }

    pub(crate) fn alias(&self, profile: Uuid) -> Option<&str> {
        self.records
            .profiles
            .get(&profile)
            .map(|profile| profile.alias.as_str())
    }

    /// The connection owner must fence the profile's live attachment before
    /// acknowledging revocation to either the popup or the local operator.
    pub fn revoke(&mut self, profile: Uuid) -> io::Result<()> {
        let mut next = self.records.clone();
        if next.profiles.remove(&profile).is_some() {
            self.commit(next)?;
        }
        Ok(())
    }

    fn commit(&mut self, next: Records) -> io::Result<()> {
        let directory = self.path.parent().ok_or_else(invalid)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, &next).map_err(io::Error::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(&self.path).map_err(|error| error.error)?;
        self.records = next;
        File::open(directory)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn root() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[test]
    fn replay_wrong_profile_wrong_agent_expiry_rotation_and_revocation() {
        let root = root();
        let path = root.path().canonicalize().unwrap();
        let profile = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut store = Pairings::open(&path, "agent-a".into()).unwrap();
        assert!(!store.authenticates("agent-a", profile, &secret()));
        let code = store.approve();
        assert!(store
            .redeem("agent-b", profile, &code, "Fixture".into())
            .unwrap()
            .is_none());
        let first = store
            .redeem("agent-a", profile, &code, "Fixture".into())
            .unwrap()
            .unwrap();
        assert!(store
            .redeem("agent-a", other, &code, "Fixture".into())
            .unwrap()
            .is_none());
        assert!(!store.authenticates("agent-a", other, &first));
        assert!(store.authenticates("agent-a", profile, &first));
        let expired = store.approve();
        store.approval.as_mut().unwrap().expires = Instant::now();
        assert!(store
            .redeem("agent-a", profile, &expired, "Fixture".into())
            .unwrap()
            .is_none());
        let rotate = store.approve();
        let second = store
            .redeem("agent-a", profile, &rotate, "Fixture".into())
            .unwrap()
            .unwrap();
        assert!(!store.authenticates("agent-a", profile, &first));
        drop(store);
        let mut restarted = Pairings::open(&path, "agent-a".into()).unwrap();
        assert!(Pairings::open(&path, "agent-b".into()).is_err());
        assert!(restarted.authenticates("agent-a", profile, &second));
        let raw = fs::read_to_string(&restarted.path).unwrap();
        for sensitive in [first, code, rotate, second.clone()] {
            assert!(!raw.contains(&sensitive));
        }
        restarted
            .records
            .profiles
            .get_mut(&profile)
            .unwrap()
            .expires = 0;
        assert!(!restarted.authenticates("agent-a", profile, &second));
        restarted.revoke(profile).unwrap();
        assert!(!Pairings::open(&path, "agent-a".into())
            .unwrap()
            .authenticates("agent-a", profile, &second));
    }
}
