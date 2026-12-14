//! One-shot native inputs. Only the foreground Codex request receives these paths.
use super::*;

enum Kind {
    Image,
    Audio,
    Video,
}
fn kind(path: &Path) -> Result<Kind> {
    if !path.is_absolute() {
        return Err(Error::other("Expected a local media path"));
    }
    match path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => Ok(Kind::Image),
        "wav" | "mp3" | "m4a" | "ogg" => Ok(Kind::Audio),
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => Ok(Kind::Video),
        _ => Err(Error::other("Unsupported media format")),
    }
}

impl crate::CatalogModel {
    pub fn check_media(&self, path: &Path) -> Result<()> {
        let needed = match kind(path)? {
            Kind::Audio => "audio",
            _ => "image",
        };
        if !self.input_modalities.iter().any(|m| m == needed) {
            return Err(Error::other("Unsupported model input"));
        }
        Ok(())
    }
}

impl Server {
    pub fn set_media(&mut self, files: Vec<PathBuf>) {
        self.connection.media = files;
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    pub items: Vec<Value>,
    temporary: Vec<tempfile::TempDir>,
}

pub(super) async fn prepare(files: Vec<PathBuf>, audio: bool) -> Result<Prepared> {
    let mut out = Prepared::default();
    for path in files {
        let meta = tokio::fs::metadata(&path).await?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(Error::other("Unreadable media"));
        }
        match kind(&path)? {
            Kind::Image => out.items.push(json!({"type":"localImage","path":path})),
            Kind::Audio => out.items.push(json!({"type":"localAudio","path":path})),
            Kind::Video => video(&path, audio, &mut out).await?,
        }
    }
    Ok(out)
}

async fn tool(name: &str) -> Result<Command> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let path = dir.join(&exe);
        if path.is_absolute() && tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
            let mut cmd = Command::new(path);
            #[cfg(windows)]
            cmd.creation_flags(0x08000000);
            cmd.kill_on_drop(true)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .args([
                    "-v",
                    "error",
                    "-protocol_whitelist",
                    "file",
                    "-format_whitelist",
                    "mov,matroska,webm,avi",
                ]);
            return Ok(cmd);
        }
    }
    Err(Error::other("Missing FFmpeg or FFprobe"))
}

// 当前协议只有 localImage 和 localAudio。按时间均匀采样，明确告知模型采样范围，不能把视频路径当作已读内容。
async fn video(path: &Path, audio: bool, out: &mut Prepared) -> Result<()> {
    let probe = tool("ffprobe")
        .await?
        .args([
            "-show_entries",
            "format=duration:stream=codec_type",
            "-of",
            "json",
            "-i",
        ])
        .arg(path)
        .output()
        .await?;
    if !probe.status.success() {
        return Err(Error::other("Video probe failed"));
    }
    let info: Value = serde_json::from_slice(&probe.stdout)?;
    let seconds = info["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.)
        .ok_or_else(|| Error::other("Invalid clip duration"))?;
    let sound = audio
        && seconds <= 1200.
        && info["streams"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v["codec_type"] == "audio"));
    let dir = tokio::task::spawn_blocking(tempfile::tempdir).await??;
    let mut cmd = tool("ffmpeg").await?;
    cmd.current_dir(dir.path()).arg("-i").arg(path).args(["-map","0:v:0","-vf",
        &format!("fps=fps=8/{seconds:.6}:round=up,scale=w='min(iw,1280)':h='min(ih,1280)':force_original_aspect_ratio=decrease"),
        "-frames:v","8","-q:v","3","frame-%d.jpg"]);
    if sound {
        cmd.args([
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-t",
            "1200",
            "audio.wav",
        ]);
    }
    if !cmd.status().await?.success() {
        return Err(Error::other("Video extraction failed"));
    }
    let mut frames = vec![];
    for n in 1..=8 {
        let file = dir.path().join(format!("frame-{n}.jpg"));
        if tokio::fs::try_exists(&file).await? {
            frames.push(json!({"type":"localImage","path":file}));
        }
    }
    if frames.is_empty() {
        return Err(Error::other("No frames decoded"));
    }
    let track = if sound {
        "audio included"
    } else {
        "no audio supplied"
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let note = format!(
        "Attached video {name:?} ({seconds:.2}s). {} sampled frames in chronological order, {track}. Only sampled moments are visible.",
        frames.len()
    );
    out.items
        .push(json!({"type":"text","text":note,"text_elements":[]}));
    out.items.extend(frames);
    if sound {
        out.items
            .push(json!({"type":"localAudio","path":dir.path().join("audio.wav")}));
    }
    out.temporary.push(dir);
    Ok(())
}

#[tokio::test]
#[ignore = "uses installed FFmpeg and a disposable test pattern, no model"]
async fn sampled_video_with_and_without_sound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clip.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=12",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440",
            "-t",
            "2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&path)
        .status()
        .await
        .unwrap();
    assert!(status.success());
    for audio in [false, true] {
        let media = prepare(vec![path.clone()], audio).await.unwrap();
        assert_eq!(
            media
                .items
                .iter()
                .filter(|v| v["type"] == "localImage")
                .count(),
            8
        );
        assert_eq!(media.items.iter().any(|v| v["type"] == "localAudio"), audio);
        let frame = PathBuf::from(media.items[1]["path"].as_str().unwrap());
        assert!(frame.is_file());
        drop(media);
        assert!(!frame.exists());
    }
}
