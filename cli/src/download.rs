//! Fetching Glide's speech models: plain HTTPS downloads, unpacked in Rust (no curl or tar).

use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;

/// Downloads `url` to `dest` (through `dest.part`), printing progress for big files.
pub async fn file(url: &str, dest: &Path) -> Result<()> {
    // Named for this process, so `glide setup` and the daemon can download at the same time.
    let part = dest.with_extension(format!("{}.part", std::process::id()));
    let resp = reqwest::get(url).await.with_context(|| format!("downloading {url}"))?;
    if !resp.status().is_success() {
        bail!("downloading {url}: {}", resp.status());
    }
    let total = resp.content_length();
    let mut out = std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let mut body = resp.bytes_stream();
    let (mut got, mut shown) = (0u64, 0u64);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.with_context(|| format!("downloading {url}"))?;
        out.write_all(&chunk)?;
        got += chunk.len() as u64;
        if let Some(t) = total.filter(|t| *t > 20_000_000) {
            let pct = got * 100 / t;
            if pct >= shown + 5 {
                shown = pct - pct % 5;
                print!("\r  {shown}% of {} MB", t / 1_000_000);
                let _ = std::io::stdout().flush();
            }
        }
    }
    if shown > 0 {
        println!();
    }
    if total.is_some_and(|t| t != got) {
        bail!("downloading {url}: the connection ended early");
    }
    out.sync_all()?;
    drop(out);
    std::fs::rename(&part, dest)?;
    Ok(())
}

/// Downloads a `.tar.bz2` and unpacks it into `dir`.
pub async fn tar_bz2(url: &str, dir: &Path) -> Result<()> {
    let archive = dir.join(format!(".download-{}.tar.bz2", std::process::id()));
    file(url, &archive).await?;
    println!("  unpacking…");
    let (a, d) = (archive.clone(), dir.to_path_buf());
    let unpacked = tokio::task::spawn_blocking(move || unpack(&a, &d)).await?;
    let _ = std::fs::remove_file(&archive);
    unpacked
}

fn unpack(archive: &Path, dir: &Path) -> Result<()> {
    let f = std::fs::File::open(archive)?;
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(std::io::BufReader::new(f)));
    // Refuses entries that would land outside `dir`.
    tar.unpack(dir).context("unpacking the model")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_tar_bz2() {
        let dir = std::env::temp_dir().join(format!("glide-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("m.tar.bz2");
        {
            let bz = bzip2::write::BzEncoder::new(std::fs::File::create(&archive).unwrap(), bzip2::Compression::fast());
            let mut b = tar::Builder::new(bz);
            let data = b"tokens";
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "model-x/tokens.txt", &data[..]).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        unpack(&archive, &dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("model-x/tokens.txt")).unwrap(), "tokens");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
