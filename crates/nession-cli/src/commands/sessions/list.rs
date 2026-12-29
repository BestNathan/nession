//! `nession sessions list` — list Sessions from the Server registry.

use crate::connection::connect_with_scoped_session_id;
use anyhow::Result;
use nession_protocol::contracts::session::v1::ServerSessionListReply;

pub async fn run(server_url: &str, auth_token: &str, agent_id: Option<&str>) -> Result<()> {
    // Connect to the server
    let mut client = connect_with_scoped_session_id(server_url, auth_token).await?;

    // Fetch sessions. Reading the contract's union is also what fixes a refusal
    // here: the consumer this replaces pulled `payload["sessions"]` out and ran
    // it through `Vec<SessionInfo>`, so a refusal — which has no `sessions` key
    // at all — surfaced as a serde error about a missing field rather than as
    // the sentence the server actually sent.
    let sessions = match client.list_sessions(agent_id).await? {
        ServerSessionListReply::Listed(list) => list.sessions,
        ServerSessionListReply::Refused(refusal) => {
            anyhow::bail!("Server refused to list sessions: {}", refusal.message)
        }
    };

    // Close connection
    client.close().await.ok();

    // Display results
    if sessions.is_empty() {
        if let Some(aid) = agent_id {
            println!("No sessions found for agent '{aid}'.");
        } else {
            println!("No sessions found.");
        }
        return Ok(());
    }

    // The declared parent association (#4729) is shown only when some listed
    // Session has one, so the ordinary table is unchanged. The pair is an
    // exact incarnation; a same-name replacement is a different reference and
    // is printed as declared (the CLI never resolves it).
    let show_parent = sessions.iter().any(|session| session.parent.is_some());
    println!();
    println!("Sessions:");
    if show_parent {
        println!(
            "{:<34}{:<16}{:<14}{:<12}{:<10}{:<10}PARENT",
            "SESSION ID", "AGENT", "NAME", "STATUS", "WINDOWS", "ATTACHED"
        );
    } else {
        println!(
            "{:<34}{:<16}{:<14}{:<12}{:<10}ATTACHED",
            "SESSION ID", "AGENT", "NAME", "STATUS", "WINDOWS"
        );
    }

    for session in &sessions {
        if show_parent {
            let parent = session
                .parent
                .as_ref()
                .map(|parent| format!("{}@{}", parent.session_id, parent.instance_id))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "{:<34}{:<16}{:<14}{:<12}{:<10}{:<10}{parent}",
                session.session_id,
                session.agent_id,
                session.session_name,
                session.status,
                session.window_count,
                session.attached_clients,
            );
        } else {
            println!(
                "{:<34}{:<16}{:<14}{:<12}{:<10}{}",
                session.session_id,
                session.agent_id,
                session.session_name,
                session.status,
                session.window_count,
                session.attached_clients,
            );
        }
    }
    println!();
    println!("{} session(s) total", sessions.len());

    Ok(())
}
