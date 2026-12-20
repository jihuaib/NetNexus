//! Verify Tauri signatures before assembling the feeds on a separate host.
//! The trusted comment binds both the version and the platform-specific filename.
use std::{env, fs, io::Read, path::Path};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};

fn decode(text: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(text.trim())?)?)
}

fn verify(key: &PublicKey, path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .context("missing artifact name")?;
    let signed = fs::read_to_string(path.with_file_name(format!("{name}.sig")))?;
    let signature = Signature::decode(&decode(&signed)?)?;
    let mut verifier = key.verify_stream(&signature)?;
    let mut file = fs::File::open(path)?;
    let mut buffer = [0; 64 * 1024];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        verifier.update(&buffer[..size]);
    }
    verifier.finalize()?;
    let field = |prefix: &str| {
        signature
            .trusted_comment()
            .split('\t')
            .find_map(|v| v.strip_prefix(prefix))
    };
    ensure!(
        field("version:") == Some(env!("CARGO_PKG_VERSION")),
        "wrong signed version"
    );
    ensure!(field("file:") == Some(name), "wrong signed filename");
    Ok(())
}

fn main() -> Result<()> {
    let key = PublicKey::decode(&decode(&env::var("NETNEXUS_UPDATER_PUBLIC_KEY")?)?)?;
    let paths = env::args_os().skip(1);
    ensure!(paths.len() > 0, "expected one or more signed artifacts");
    for path in paths {
        let path = Path::new(&path);
        verify(&key, path).with_context(|| format!("cannot verify {}", path.display()))?;
    }
    Ok(())
}
