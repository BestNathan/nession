//! A scoped Server create's immutable final acknowledgement. Only a matching
//! live incarnation can be used to query its receipt after reconnect.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct Record {
    agent_id: String,
    response: Value,
}

fn canonical_uuid(value: &str) -> Result<()> {
    ensure!(
        Uuid::parse_str(value)?.to_string() == value,
        "invalid receipt identity"
    );
    Ok(())
}

/// A new directory entry must itself reach its parent before a successful
/// receipt can survive a host crash. Existing Session directories are shared
/// with the metadata owner and retain their existing permissions.
fn ensure_directory(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(metadata.is_dir(), "receipt path is not a directory");
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = path.parent().context("receipt path has no parent")?;
    ensure_directory(parent)?;
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                std::fs::symlink_metadata(path)?.is_dir(),
                "receipt path is not a directory"
            );
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(crate) fn persist(root: &Path, agent_id: &str, response: &Value) -> Result<()> {
    let instance = response
        .get("instance_id")
        .and_then(Value::as_str)
        .context("missing instance")?;
    canonical_uuid(instance)?;
    canonical_uuid(
        response
            .get("request_id")
            .and_then(Value::as_str)
            .context("missing command")?,
    )?;
    ensure!(
        response.get("success").and_then(Value::as_bool) == Some(true)
            && response.get("command").and_then(Value::as_str) == Some("session.create")
            && response
                .get("session_name")
                .and_then(Value::as_str)
                .is_some(),
        "invalid create receipt"
    );
    let directory = root.join(instance);
    ensure_directory(&directory)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(
        &mut tmp,
        &Record {
            agent_id: agent_id.to_owned(),
            response: response.clone(),
        },
    )?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(directory.join("create-receipt.json"))?;
    #[cfg(unix)]
    {
        std::fs::File::open(directory)?.sync_all()?;
        // Metadata may have created the incarnation directory just before
        // receipt publication, or another Session may have created the root.
        std::fs::File::open(root)?.sync_all()?;
        std::fs::File::open(root.parent().context("receipt root has no parent")?)?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn read(
    root: &Path,
    agent_id: &str,
    name: &str,
    command_id: &str,
    instance: &str,
) -> Result<Value> {
    canonical_uuid(instance)?;
    canonical_uuid(command_id)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(root.join(instance).join("create-receipt.json"))?;
    ensure!(file.metadata()?.is_file(), "invalid receipt file");
    let record: Record = serde_json::from_reader(std::io::BufReader::new(file))?;
    let response = record.response;
    ensure!(
        record.agent_id == agent_id
            && response.get("command").and_then(Value::as_str) == Some("session.create")
            && response.get("success").and_then(Value::as_bool) == Some(true)
            && response.get("request_id").and_then(Value::as_str) == Some(command_id)
            && response.get("session_name").and_then(Value::as_str) == Some(name)
            && response.get("instance_id").and_then(Value::as_str) == Some(instance),
        "create receipt identity mismatch"
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_reads_only_the_original_agent_command_and_incarnation() {
        let root = tempfile::tempdir().unwrap();
        let instance = Uuid::new_v4().to_string();
        let command = Uuid::new_v4().to_string();
        let ack = serde_json::json!({"request_id":command, "command":"session.create",
            "instance_id":instance,"session_name":"child","success":true,"warnings":["one"],"workspace":"/workspace"});
        persist(root.path(), "node", &ack).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let directory = root.path().join(&instance);
            assert_eq!(
                std::fs::metadata(&directory).unwrap().permissions().mode() & 0o077,
                0
            );
            assert_eq!(
                std::fs::metadata(directory.join("create-receipt.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        assert_eq!(
            read(root.path(), "node", "child", &command, &instance).unwrap(),
            ack
        );
        assert!(persist(root.path(), "node", &ack).is_err());
        assert!(read(root.path(), "other", "child", &command, &instance).is_err());
        assert!(read(root.path(), "node", "other", &command, &instance).is_err());
        assert!(read(
            root.path(),
            "node",
            "child",
            &Uuid::new_v4().to_string(),
            &instance
        )
        .is_err());
        assert!(read(
            root.path(),
            "node",
            "child",
            &command,
            &Uuid::new_v4().to_string()
        )
        .is_err());
    }
}
