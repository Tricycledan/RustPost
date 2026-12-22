use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::config::MediaSettings;

/// Bound simultaneous CPU-heavy decoders and their aggregate memory use.
static CONVERSIONS: Semaphore = Semaphore::const_new(2);
const STDERR_LIMIT: usize = 64 * 1024;
const STDOUT_LIMIT: usize = 256 * 1024;
const WEBP_ENCODER: &str = "libwebp";
const VP9_ENCODER: &str = "libvpx-vp9";
const OPUS_ENCODER: &str = "libopus";

#[derive(Debug, Clone)]
pub struct FfmpegStatus {
    pub available: bool,
    pub version: String,
    /// The `WebP` encoder and muxer needed by images and profile thumbnails are available.
    pub supports_webp: bool,
    /// The `WebM` encoders and muxer are available, including Opus for any audio.
    pub supports_vp9: bool,
    pub error: Option<String>,
}

impl FfmpegStatus {
    #[must_use]
    pub fn summary(&self) -> String {
        if !self.available {
            return "FFmpeg unavailable. Original uploads retained.".to_owned();
        }
        let mut summary = format!(
            "{}. WebP images and thumbnails {}. WebM (VP9 + Opus) {}.",
            self.version,
            if self.supports_webp {
                "supported"
            } else {
                "unavailable, original images retained"
            },
            if self.supports_vp9 {
                "supported"
            } else {
                "unavailable, original videos retained"
            },
        );
        if let Some(reason) = &self.error {
            summary.push(' ');
            summary.push_str(reason);
        }
        summary
    }
}

pub async fn probe(settings: &MediaSettings) -> FfmpegStatus {
    let output = run_ffmpeg(
        &settings.ffmpeg_path,
        &["-version".to_owned()],
        Duration::from_secs(10),
    )
    .await;
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            return FfmpegStatus {
                available: false,
                version: String::new(),
                supports_webp: false,
                supports_vp9: false,
                error: Some(format!("ffmpeg probe failed: {error}")),
            };
        }
    };
    if !output.status.success() {
        return FfmpegStatus {
            available: false,
            version: String::new(),
            supports_webp: false,
            supports_vp9: false,
            error: Some("ffmpeg -version failed".to_owned()),
        };
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout
        .lines()
        .next()
        .unwrap_or("ffmpeg")
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    let (encoders, muxers) = tokio::join!(
        listing(&settings.ffmpeg_path, "-encoders"),
        listing(&settings.ffmpeg_path, "-muxers"),
    );
    inspect(version, encoders.as_deref(), muxers.as_deref())
}

async fn listing(path: &str, option: &str) -> Option<String> {
    let output = run_ffmpeg(
        path,
        &["-hide_banner".to_owned(), option.to_owned()],
        Duration::from_secs(10),
    )
    .await
    .ok()?;
    // A full buffer may be a truncated prefix, even when the command succeeded.
    if !output.status.success() || output.stdout.len() >= STDOUT_LIMIT {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn inspect(version: String, encoders: Option<&str>, muxers: Option<&str>) -> FfmpegStatus {
    // Decoder rows have the same flags as encoder rows. Check the heading too.
    let encoders = encoders.filter(|text| text.trim_start().lines().next() == Some("Encoders:"));
    let muxers = muxers.filter(|text| {
        matches!(
            text.trim_start().lines().next(),
            Some("Formats:" | "File formats:" | "Muxers:")
        )
    });
    let (Some(encoders), Some(muxers)) = (encoders, muxers) else {
        return FfmpegStatus {
            available: true,
            version,
            supports_webp: false,
            supports_vp9: false,
            error: Some("FFmpeg encoder or muxer inspection failed.".to_owned()),
        };
    };
    let encoder = |kind: u8, name: &str| {
        encoders.lines().any(|line| {
            let mut fields = line.split_ascii_whitespace();
            matches!(fields.next().map(str::as_bytes),
                Some([first, b'.' | b'F', b'.' | b'S', b'.' | b'X', b'.' | b'B', b'.' | b'D']) if *first == kind)
                && fields.next() == Some(name)
        })
    };
    let muxer = |name: &str| {
        muxers.lines().any(|line| {
            let mut fields = line.split_ascii_whitespace();
            matches!(fields.next(), Some("E" | "DE")) && fields.next() == Some(name)
        })
    };
    let webp = encoder(b'V', WEBP_ENCODER);
    let vp9 = encoder(b'V', VP9_ENCODER);
    let opus = encoder(b'A', OPUS_ENCODER);
    let image_muxer = muxer("webp");
    let video_muxer = muxer("webm");
    let missing = [
        (webp, WEBP_ENCODER),
        (image_muxer, "WebP muxer"),
        (vp9, VP9_ENCODER),
        (opus, OPUS_ENCODER),
        (video_muxer, "WebM muxer"),
    ]
    .into_iter()
    .filter_map(|(present, name)| (!present).then_some(name))
    .collect::<Vec<_>>();
    FfmpegStatus {
        available: true,
        version,
        supports_webp: webp && image_muxer,
        // We don't probe each upload for audio. Never assume a video is silent.
        supports_vp9: vp9 && opus && video_muxer,
        error: (!missing.is_empty()).then(|| format!("Missing {}.", missing.join(", "))),
    }
}

/// # Errors
/// Returns an error if `FFmpeg` cannot run, times out or reports a failed conversion.
pub async fn convert_image_to_webp(
    settings: &MediaSettings,
    input: &Path,
    output: &Path,
) -> anyhow::Result<String> {
    let args = image_webp_args(settings, input, output);
    let result = run_ffmpeg(&settings.ffmpeg_path, &args, Duration::from_mins(2)).await?;
    if result.status.success() {
        validate_output(output, settings.max_image_size, "image/webp").await?;
        Ok(stderr_summary(&result.stderr))
    } else {
        anyhow::bail!(stderr_summary(&result.stderr));
    }
}

/// # Errors
/// Returns an error if `FFmpeg` cannot run, times out or reports a failed conversion.
pub async fn convert_image_to_webp_thumbnail(
    settings: &MediaSettings,
    input: &Path,
    output: &Path,
    size: u16,
) -> anyhow::Result<String> {
    let args = image_webp_thumbnail_args(settings, input, output, size);
    let result = run_ffmpeg(&settings.ffmpeg_path, &args, Duration::from_mins(2)).await?;
    if result.status.success() {
        validate_output(output, settings.max_image_size, "image/webp").await?;
        Ok(stderr_summary(&result.stderr))
    } else {
        anyhow::bail!(stderr_summary(&result.stderr));
    }
}

/// # Errors
/// Returns an error if `FFmpeg` cannot run, times out or reports a failed conversion.
pub async fn convert_video_to_webm(
    settings: &MediaSettings,
    input: &Path,
    output: &Path,
) -> anyhow::Result<String> {
    let args = video_webm_args(settings, input, output);
    let result = run_ffmpeg(&settings.ffmpeg_path, &args, Duration::from_mins(5)).await?;
    if result.status.success() {
        validate_output(output, settings.max_video_size, "video/webm").await?;
        Ok(stderr_summary(&result.stderr))
    } else {
        anyhow::bail!(stderr_summary(&result.stderr));
    }
}

async fn run_ffmpeg(path: &str, args: &[String], duration: Duration) -> anyhow::Result<Output> {
    let _permit = timeout(Duration::from_secs(30), CONVERSIONS.acquire())
        .await
        .map_err(|_| anyhow::anyhow!("media processing is busy; try again shortly"))??;
    let mut child = Command::new(path)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("ffmpeg stdout unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("ffmpeg stderr unavailable"))?;
    let result = timeout(duration, async {
        tokio::try_join!(
            child.wait(),
            read_bounded_output(stdout, STDOUT_LIMIT, false),
            read_bounded_output(stderr, STDERR_LIMIT, true)
        )
    })
    .await;
    let failure = match result {
        Ok(Ok((status, stdout, stderr))) => {
            return Ok(Output {
                status,
                stdout,
                stderr,
            });
        }
        Ok(Err(error)) => error.into(),
        Err(_) => anyhow::anyhow!("ffmpeg timed out"),
    };
    // Tokio's kill waits on success. If it fails, still try to reap the
    // child and preserve the original timeout or pipe error for the caller.
    if let Err(error) = child.kill().await {
        tracing::warn!(%error, "FFmpeg process termination failed");
        if let Err(error) = child.wait().await {
            tracing::warn!(%error, "FFmpeg process wait failed");
        }
    }
    Err(failure)
}

/// Drain continuously to avoid pipe deadlocks, retaining only a bounded tail.
async fn read_bounded_output<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
    tail: bool,
) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::with_capacity(limit);
    let mut buffer = vec![0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if tail {
            let overflow = output.len().saturating_add(read).saturating_sub(limit);
            if overflow > 0 {
                output.drain(..overflow);
            }
            output.extend_from_slice(&buffer[..read]);
        } else {
            let remaining = limit.saturating_sub(output.len()).min(read);
            output.extend_from_slice(&buffer[..remaining]);
        }
    }
    Ok(output)
}

async fn validate_output(path: &Path, max_bytes: u64, mime: &str) -> anyhow::Result<()> {
    let metadata = tokio::fs::metadata(path).await?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() > 0 && metadata.len() < max_bytes,
        "media conversion produced an empty or oversized output"
    );
    let mut file = tokio::fs::File::open(path).await?;
    let mut prefix = [0u8; 4096];
    let read = file.read(&mut prefix).await?;
    anyhow::ensure!(
        infer::get(&prefix[..read]).is_some_and(|kind| kind.mime_type() == mime),
        "media conversion produced an invalid format"
    );
    Ok(())
}

fn safety_args() -> Vec<String> {
    [
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-threads",
        "2",
        "-max_pixels",
        "100000000",
        "-y",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn image_webp_args(settings: &MediaSettings, input: &Path, output: &Path) -> Vec<String> {
    safety_args()
        .into_iter()
        .chain([
            "-i".to_owned(),
            input.display().to_string(),
            "-vf".to_owned(),
            "scale='min(1600,iw)':-2".to_owned(),
            "-threads".to_owned(),
            "2".to_owned(),
            "-map_metadata".to_owned(),
            "-1".to_owned(),
            "-c:v".to_owned(),
            WEBP_ENCODER.to_owned(),
            "-quality".to_owned(),
            settings.webp_quality.to_string(),
            "-fs".to_owned(),
            settings.max_image_size.to_string(),
            output.display().to_string(),
        ])
        .collect()
}

fn image_webp_thumbnail_args(
    settings: &MediaSettings,
    input: &Path,
    output: &Path,
    size: u16,
) -> Vec<String> {
    let size = size.to_string();
    safety_args()
        .into_iter()
        .chain([
            "-i".to_owned(),
            input.display().to_string(),
            "-vf".to_owned(),
            format!("scale={size}:{size}:force_original_aspect_ratio=increase,crop={size}:{size}"),
            "-threads".to_owned(),
            "2".to_owned(),
            "-map_metadata".to_owned(),
            "-1".to_owned(),
            "-c:v".to_owned(),
            WEBP_ENCODER.to_owned(),
            "-quality".to_owned(),
            settings.webp_quality.to_string(),
            "-fs".to_owned(),
            settings.max_image_size.to_string(),
            output.display().to_string(),
        ])
        .collect()
}

fn video_webm_args(settings: &MediaSettings, input: &Path, output: &Path) -> Vec<String> {
    safety_args()
        .into_iter()
        .chain([
            "-i".to_owned(),
            input.display().to_string(),
            "-threads".to_owned(),
            "2".to_owned(),
            "-map_metadata".to_owned(),
            "-1".to_owned(),
            "-c:v".to_owned(),
            VP9_ENCODER.to_owned(),
            "-pix_fmt".to_owned(),
            "yuv420p".to_owned(),
            "-colorspace".to_owned(),
            "bt709".to_owned(),
            "-color_primaries".to_owned(),
            "bt709".to_owned(),
            "-color_trc".to_owned(),
            "bt709".to_owned(),
            "-crf".to_owned(),
            settings.vp9_crf.to_string(),
            "-deadline".to_owned(),
            settings.vp9_deadline.clone(),
            "-b:v".to_owned(),
            "0".to_owned(),
            "-c:a".to_owned(),
            OPUS_ENCODER.to_owned(),
            "-fs".to_owned(),
            settings.max_video_size.to_string(),
            output.display().to_string(),
        ])
        .collect()
}

#[must_use]
pub fn stderr_summary(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let mut tail = text.lines().rev().take(8).collect::<Vec<_>>();
    tail.reverse();
    tail.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENCODERS: &str =
        "Encoders:\n V....D libwebp WebP\n V....D libvpx-vp9 VP9\n A....D libopus Opus\n";
    const MUXERS: &str = "Formats:\n  E webm WebM\n  E webp WebP\n";

    #[test]
    fn stderr_summary_preserves_order_and_normalizes_line_endings() {
        assert_eq!(stderr_summary(b""), "");
        assert_eq!(stderr_summary(b"one\r\n\r\n\xff\n"), "one\n\n\u{fffd}");
        assert_eq!(
            stderr_summary(b"1\n2\n3\n4\n5\n6\n7\n8\n9\n"),
            "2\n3\n4\n5\n6\n7\n8\n9"
        );
    }

    #[test]
    fn recipes_require_exact_encoders_and_muxers() {
        use crate::media::{MediaKind, jobs::conversion_requested};
        let mut settings = crate::config::Settings::default();
        let status = inspect("ffmpeg fixture".into(), Some(ENCODERS), Some(MUXERS));
        assert!(status.supports_webp && status.supports_vp9 && status.error.is_none());
        assert!(conversion_requested(&settings, &status, MediaKind::Image));
        assert!(conversion_requested(&settings, &status, MediaKind::Video));
        assert!(!conversion_requested(
            &settings,
            &status,
            MediaKind::Markdown
        ));
        for (name, lookalike, reason) in [
            ("libwebp", "libwebp_anim libwebp webp", "libwebp"),
            ("libvpx-vp9", "vp9_vaapi libvpx-vp9 vp9", "libvpx-vp9"),
            ("A....D libopus", "A..X.D opus libopus", "libopus"),
            ("E webm", "D webm\n E webm_chunk", "WebM muxer"),
            ("E webp", "E image2 webp", "WebP muxer"),
        ] {
            let encoders = ENCODERS.replace(name, lookalike);
            let muxers = MUXERS.replace(name, lookalike);
            let status = inspect(String::new(), Some(&encoders), Some(&muxers));
            let missing_webp = name.contains("webp");
            assert_eq!(
                conversion_requested(&settings, &status, MediaKind::Image),
                !missing_webp
            );
            assert_eq!(
                conversion_requested(&settings, &status, MediaKind::Video),
                missing_webp
            );
            assert!(status.summary().contains(reason));
            assert!(status.summary().contains("retained"));
        }
        settings.media.convert_videos_to_webm = false;
        assert!(!conversion_requested(&settings, &status, MediaKind::Video));
        let decoders = ENCODERS.replace("Encoders:", "Decoders:");
        for (encoders, muxers) in [
            (None, Some(MUXERS)),
            (Some(ENCODERS), None),
            (Some(decoders.as_str()), Some(MUXERS)),
        ] {
            let status = inspect("ffmpeg version 8".into(), encoders, muxers);
            assert!(status.available && !status.supports_webp && !status.supports_vp9);
            assert!(status.summary().contains("inspection failed"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_and_truncated_listings_never_enable_conversion() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let program = dir.path().join("ffmpeg");
        let mut settings = crate::config::Settings::default().media;
        settings.ffmpeg_path = program.to_string_lossy().into_owned();
        assert!(!probe(&settings).await.available);
        for failure in ["exit 1", "dd if=/dev/zero bs=1024 count=257"] {
            std::fs::write(
                &program,
                format!(
                    r#"#!/bin/sh
case "$1 $2" in
  '-version ') echo 'ffmpeg fixture';;
  '-hide_banner -encoders') echo '{ENCODERS}'; {failure};;
  '-hide_banner -muxers') echo '{MUXERS}';;
  *) exit 2;;
esac
"#
                ),
            )?;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700))?;
            let status = probe(&settings).await;
            assert!(status.available && !status.supports_webp && !status.supports_vp9);
            assert!(status.summary().contains("inspection failed"));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stalled_ffmpeg_times_out() {
        let result = run_ffmpeg(
            "/bin/sh",
            &["-c".into(), "exec sleep 30".into()],
            Duration::from_millis(100),
        )
        .await;
        assert!(matches!(result, Err(error) if error.to_string() == "ffmpeg timed out"));
    }
}
