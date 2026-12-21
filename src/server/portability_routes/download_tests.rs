use super::*;
use anyhow::Context as _;
use http_body_util::BodyExt as _;
use std::fs;
use std::time::{Duration, SystemTime};

const NAME: &str = "archive.tar.gz";

struct Fixture {
    _directory: tempfile::TempDir,
    paths: RuntimePaths,
    path: std::path::PathBuf,
    bytes: Vec<u8>,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let directory = tempfile::tempdir()?;
        let paths = RuntimePaths::from_data_dir(directory.path().to_owned());
        fs::create_dir(&paths.tmp_dir)?;
        let path = paths
            .tmp_dir
            .join(format!("{}{NAME}", portability::EXPORT_TMP_PREFIX));
        Ok(Self {
            _directory: directory,
            paths,
            path,
            bytes: (0..=255).cycle().take(128 * 1024 + 1).collect(),
        })
    }

    fn stage(&self) -> io::Result<TempPath> {
        fs::write(&self.path, &self.bytes)?;
        TempPath::try_from_path(&self.path)
    }

    fn download(&self) -> AppResult<Response> {
        let protection = ExportGuard::reserve(&self.path)?;
        stream_staged_file(protection, self.stage()?, NAME)
    }

    fn assert_released(&self) -> io::Result<()> {
        assert!(!self.path.try_exists()?);
        assert!(!crate::runtime::export_active(&self.path));
        Ok(())
    }
}

#[tokio::test]
async fn download_preserves_headers_and_bytes_through_eof() -> anyhow::Result<()> {
    let fixture = Fixture::new()?;
    let response = fixture.download()?;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers[header::CONTENT_TYPE], "application/gzip");
    assert_eq!(
        headers[header::CONTENT_LENGTH],
        fixture.bytes.len().to_string()
    );
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        r#"attachment; filename="archive.tar.gz""#
    );
    assert_eq!(
        response.into_body().collect().await?.to_bytes(),
        fixture.bytes
    );
    fixture.assert_released()?;
    Ok(())
}

#[tokio::test]
async fn drop_before_poll_mid_stream_and_at_declared_length() -> anyhow::Result<()> {
    let fixture = Fixture::new()?;
    for stop_after in [0, 1, fixture.bytes.len()] {
        let mut body = fixture.download()?.into_body();
        let mut received = 0;
        while received < stop_after {
            let frame = body.frame().await.transpose()?.context("premature EOF")?;
            let data = frame.data_ref().context("expected archive data")?;
            assert!(!data.is_empty() && data.len() <= 64 * 1024);
            received += data.len();
        }
        assert!(fixture.path.try_exists()?);
        assert!(crate::runtime::export_active(&fixture.path));
        drop(body);
        fixture.assert_released()?;
    }
    Ok(())
}

#[test]
fn open_and_header_failures_release_staged_download() -> anyhow::Result<()> {
    let fixture = Fixture::new()?;
    let missing = TempPath::try_from_path(&fixture.path)?;
    let protection = ExportGuard::reserve(&fixture.path)?;
    assert!(
        matches!(stream_staged_file(protection, missing, NAME), Err(AppError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    fixture.assert_released()?;
    let protection = ExportGuard::reserve(&fixture.path)?;
    assert!(stream_staged_file(protection, fixture.stage()?, "bad\nname").is_err());
    fixture.assert_released()?;
    Ok(())
}

#[tokio::test]
async fn failed_read_releases_archive_before_returning_error() -> anyhow::Result<()> {
    let fixture = Fixture::new()?;
    let path = fixture.stage()?;
    let mut body = Download {
        reader: fs::File::options().write(true).open(&path)?,
        path,
        _protection: ExportGuard::reserve(&fixture.path)?,
    }
    .into_body();
    assert!(body.frame().await.context("missing read error")?.is_err());
    fixture.assert_released()?;
    Ok(())
}

#[tokio::test]
async fn cancelled_pending_read_closes_file_before_removal() -> anyhow::Result<()> {
    use tokio::sync::oneshot;

    struct HeldRead {
        file: fs::File,
        started: Option<oneshot::Sender<()>>,
        resume: Option<oneshot::Receiver<()>>,
    }
    impl io::Read for HeldRead {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if let (Some(started), Some(resume)) = (self.started.take(), self.resume.take()) {
                started.send(()).map_err(|()| io::ErrorKind::BrokenPipe)?;
                resume.blocking_recv().map_err(io::Error::other)?;
            }
            self.file.read(buffer)
        }
    }

    let fixture = Fixture::new()?;
    let (started, ready) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    let path = fixture.stage()?;
    let mut body = Download {
        reader: HeldRead {
            file: fs::File::open(&path)?,
            started: Some(started),
            resume: Some(wait),
        },
        path,
        _protection: ExportGuard::reserve(&fixture.path)?,
    }
    .into_body();
    tokio::select! {
        signal = ready => signal?,
        _ = body.frame() => anyhow::bail!("read finished before its release"),
    }
    drop(body);
    assert!(fixture.path.try_exists()?);
    assert!(crate::runtime::export_active(&fixture.path));
    resume
        .send(())
        .map_err(|()| anyhow::anyhow!("read worker stopped"))?;
    tokio::time::timeout(Duration::from_secs(5), async {
        while crate::runtime::export_active(&fixture.path) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    fixture.assert_released()?;
    Ok(())
}

#[tokio::test]
async fn stale_sweep_skips_only_the_live_download() -> anyhow::Result<()> {
    let fixture = Fixture::new()?;
    let mut body = fixture.download()?.into_body();
    let first = body.frame().await.transpose()?.context("premature EOF")?;
    let first = first.data_ref().context("expected archive data")?;
    let abandoned = fixture
        .paths
        .tmp_dir
        .join("account-export-abandoned.tar.gz");
    let fresh = fixture.paths.tmp_dir.join("account-export-fresh.tar.gz");
    let unrelated = fixture.paths.tmp_dir.join("keep.tar.gz");
    let old = SystemTime::now()
        .checked_sub(Duration::from_hours(2))
        .context("timestamp")?;
    for path in [&abandoned, &fresh, &unrelated] {
        fs::write(path, b"fixture")?;
    }
    for path in [&fixture.path, &abandoned, &unrelated] {
        fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(old)?;
    }
    // Other tests can briefly hold the process-wide staging guard.
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture
            .paths
            .cleanup_stale_temp_files(Duration::from_hours(1))?
            == 0
        {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    })
    .await??;
    assert!(fixture.path.try_exists()?);
    assert!(!abandoned.try_exists()?);
    assert!(fresh.try_exists()?);
    assert!(unrelated.try_exists()?);
    let rest = body.collect().await?.to_bytes();
    assert_eq!([first.as_ref(), rest.as_ref()].concat(), fixture.bytes);
    fixture.assert_released()?;
    Ok(())
}
