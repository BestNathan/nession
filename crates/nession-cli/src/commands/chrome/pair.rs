use anyhow::{Context, Result};
use nession_chrome_bridge::{endpoint, local};

pub async fn run() -> Result<()> {
    let nonce = local::approve(&endpoint::socket_path()?)
        .await
        .context("could not reach the local Agent to approve pairing")?;
    eprintln!("Enter this one-time code in the Nession Chrome popup within two minutes.");
    println!("{nonce}");
    Ok(())
}
