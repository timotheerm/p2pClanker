//! Signs `registry/registry.json` into `registry/registry.signed.json`.
//!
//! Usage: `cargo run -p clanker-core --bin sign-registry -- [--init] [--root <repo>]`
//! The signing key lives in `<repo>/.secrets/registry-signing.key` (hex, git-ignored).
//! `--init` creates the key if missing and writes `registry/publisher.pub`.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clanker_core::registry::{Registry, SignedRegistry};
use iroh::SecretKey;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let init = args.iter().any(|a| a == "--init");
    let root = args
        .iter()
        .position(|a| a == "--root")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let key_path = root.join(".secrets").join("registry-signing.key");
    let key = if key_path.exists() {
        let bytes: [u8; 32] = hex::decode(std::fs::read_to_string(&key_path)?.trim())?
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad key length"))?;
        SecretKey::from_bytes(&bytes)
    } else if init {
        let k = SecretKey::generate();
        std::fs::create_dir_all(key_path.parent().unwrap())?;
        std::fs::write(&key_path, hex::encode(k.to_bytes()))?;
        eprintln!("created {}", key_path.display());
        k
    } else {
        bail!(
            "no signing key at {} (use --init to create one)",
            key_path.display()
        );
    };
    let pubhex = hex::encode(key.public().as_bytes());
    std::fs::write(root.join("registry").join("publisher.pub"), &pubhex)?;

    let reg: Registry = serde_json::from_str(
        &std::fs::read_to_string(root.join("registry").join("registry.json"))
            .context("reading registry/registry.json")?,
    )?;
    let signed = SignedRegistry::sign(&reg, &key)?;
    signed.verify(&pubhex)?;
    std::fs::write(
        root.join("registry").join("registry.signed.json"),
        serde_json::to_string_pretty(&signed)?,
    )?;
    eprintln!(
        "signed registry v{} ({} models) with {pubhex}",
        reg.version,
        reg.models.len()
    );
    Ok(())
}
