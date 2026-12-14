//! The desktop voice worker owns this local, revision-scoped checkpoint.
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use futures::future::{Either, select};
use ptts::checkpoint::{Checkpoint, ResolveOptions};
use ptts::preprocess::Lang;
use ptts::synth::{DeviceKind, Quant, Synth};
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// gradium/phonon-31m-en, the snapshot pinned by ptts 0.8.5. Never resolve `main`.
const REVISION: &str = "92741c5b07d085ff840e26fea8ce43110b87852f";
const WEIGHTS: &str = "model.q8.gguf";
const VOICE: &str = "default-voice.safetensors";
const CANCELLED: &str = "Voice model load cancelled";

struct Asset {
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

const ASSETS: &[Asset] = &[
    Asset {
        name: "config.json",
        bytes: 4_634,
        sha256: "b5d0f88353638370d94035b7d73d7d6577c0554d78f8d7ecfd40490aae39ae85",
    },
    Asset {
        name: "tokenizer.json",
        bytes: 277_967,
        sha256: "691a00068fa7b989f2f3e5ae5daa2d1a5bb319f2d5360deafcfb19a8bb6e7936",
    },
    Asset {
        name: VOICE,
        bytes: 256_136,
        sha256: "dc537478eaadc1a5257fcda2e3501ab81e14c111a5d95a5838f350db2afd0f1a",
    },
    Asset {
        name: WEIGHTS,
        bytes: 64_512_352,
        sha256: "a7d9aad2cd6dc66473f24a08bc6d2939030ef4d751ef82349361fbef3272dbae",
    },
];

pub(super) fn load(
    progress: impl FnMut(u8),
    cancelled: impl Fn() -> bool,
) -> Result<Synth, String> {
    let dir = crate::shared::data_paths::paths()
        .data_root()
        .join("voice-models")
        .join("phonon-31m-en")
        .join(REVISION);
    load_at(&dir, progress, cancelled)
}

fn load_at(
    dir: &Path,
    progress: impl FnMut(u8),
    cancelled: impl Fn() -> bool,
) -> Result<Synth, String> {
    // Only the worker thread enters this runtime; inference is synchronous and needs no reactor.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Voice model load failed: {e}"))?
        .block_on(ensure_cached(dir, ASSETS, progress, &cancelled))?;
    if cancelled() {
        return Err(CANCELLED.into());
    }
    let options = ResolveOptions {
        quant: Quant::Q80,
        weights: Some(WEIGHTS),
    };
    let synth = Checkpoint::resolve(dir, options)
        .and_then(|checkpoint| {
            // Explicit registration is fallible; never silently synthesize without the voice.
            checkpoint
                .builder(Lang::En)
                .device(DeviceKind::Cpu)
                .add_voice("default", dir.join(VOICE))
                .build()
        })
        .map_err(|e| format!("Voice model load failed: {e}"))?;
    if cancelled() {
        return Err(CANCELLED.into());
    }
    Ok(synth)
}

async fn ensure_cached(
    dir: &Path,
    assets: &[Asset],
    mut progress: impl FnMut(u8),
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let cache_error = |e| format!("Voice model load failed (cache): {e}");
    let mut missing = Vec::new();
    for asset in assets {
        if cancelled() {
            return Err(CANCELLED.into());
        }
        let path = dir.join(asset.name);
        match verify(&path, asset).await {
            Ok(true) => continue,
            Ok(false) => {
                // Reject corruption on this attempt; a retry downloads only the missing file.
                fs::remove_file(path).await.map_err(cache_error)?;
                return Err(format!(
                    "Voice model load failed: invalid {}. Retry to download it again.",
                    asset.name
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => missing.push(asset),
            Err(e) => return Err(cache_error(e)),
        }
    }
    if missing.is_empty() {
        return Ok(());
    }

    fs::create_dir_all(dir).await.map_err(cache_error)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("Voice model download failed: {e}"))?;
    let total: u64 = missing.iter().map(|a| a.bytes).sum();
    let mut received = 0;
    let mut percent = 0;
    progress(0);
    for asset in missing {
        if cancelled() {
            return Err(CANCELLED.into());
        }
        let tmp = dir.join(format!("{}.part", uuid::Uuid::now_v7()));
        let transfer = download(&client, asset, &tmp, |bytes| {
            received += bytes;
            let next = (received * 100 / total).min(99) as u8;
            if next != percent {
                percent = next;
                progress(next);
            }
        });
        // Stop must also interrupt a pending connection or stalled response body.
        let stop = async {
            while !cancelled() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let result = match select(Box::pin(stop), Box::pin(transfer)).await {
            Either::Left(_) => Err(CANCELLED.into()),
            Either::Right((Err(e), _)) => {
                Err(format!("Voice model download failed ({}): {e}", asset.name))
            }
            Either::Right((Ok(()), _)) if cancelled() => Err(CANCELLED.into()),
            Either::Right((Ok(()), _)) => fs::rename(&tmp, dir.join(asset.name))
                .await
                .map_err(cache_error),
        };
        if let Err(e) = result {
            let _ = fs::remove_file(tmp).await;
            return Err(e);
        }
    }
    progress(100);
    Ok(())
}

async fn verify(path: &Path, asset: &Asset) -> io::Result<bool> {
    let mut file = fs::File::open(path).await?;
    if file.metadata().await?.len() != asset.bytes {
        return Ok(false);
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(digest == asset.sha256)
}

async fn download(
    client: &reqwest::Client,
    asset: &Asset,
    tmp: &Path,
    mut advance: impl FnMut(u64),
) -> Result<(), String> {
    let url = format!(
        "https://huggingface.co/gradium/phonon-31m-en/resolve/{REVISION}/{}",
        asset.name
    );
    // Redirects can include signed CDN parameters; don't put them in the status line.
    let network_error = |e: reqwest::Error| e.without_url().to_string();
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(network_error)?;
    let disk_error = |e: io::Error| e.to_string();
    let mut file = fs::File::create_new(tmp).await.map_err(disk_error)?;
    let mut remaining = asset.bytes;
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        let bytes = chunk.len() as u64;
        remaining = remaining.checked_sub(bytes).ok_or("unexpected file size")?;
        file.write_all(&chunk).await.map_err(disk_error)?;
        advance(bytes);
    }
    file.flush().await.map_err(disk_error)?;
    drop(file);
    if !verify(tmp, asset).await.map_err(disk_error)? {
        return Err("size or SHA-256 mismatch".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuses_verified_cache_and_rejects_same_size_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let assets = [Asset {
            name: "fixture",
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }];
        let path = dir.path().join("fixture");
        let offline: fn(u8) = |_| panic!("unexpected download");
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                fs::write(&path, b"abc").await.unwrap();
                ensure_cached(dir.path(), &assets, offline, &|| false)
                    .await
                    .unwrap();
                fs::write(&path, b"abd").await.unwrap();
                let error = ensure_cached(dir.path(), &assets, offline, &|| false)
                    .await
                    .unwrap_err();
                assert!(error.contains("invalid fixture"));
                assert!(!fs::try_exists(path).await.unwrap());
                let error = ensure_cached(dir.path(), &assets, offline, &|| true)
                    .await
                    .unwrap_err();
                assert_eq!(error, CANCELLED);
            });
    }

    #[test]
    #[ignore = "downloads ~65 MB from Hugging Face; run in release mode"]
    fn live_phonon_stream_without_playback() {
        let dir = tempfile::tempdir().unwrap();
        let mut progress = Vec::new();
        let synth = load_at(dir.path(), |p| progress.push(p), || false).unwrap();
        assert_eq!(progress.first(), Some(&0));
        assert_eq!(progress.last(), Some(&100));
        assert!(progress.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(synth.voices(), ["default"]);
        assert_eq!(synth.sample_rate(), 24_000);
        let mut chunks = 0;
        let mut audible = false;
        for chunk in synth
            .stream("This is a silent streaming test on Windows.")
            .unwrap()
        {
            let pcm = chunk.unwrap();
            assert!(pcm.iter().all(|v| v.is_finite()));
            audible |= pcm.iter().any(|v| *v != 0.0);
            chunks += usize::from(!pcm.is_empty());
        }
        assert!(chunks > 1 && audible);
        drop(synth);
        load_at(dir.path(), |_| panic!("unexpected download"), || false).unwrap();
    }
}
