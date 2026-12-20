use std::sync::{Arc, mpsc};
use std::task::{Context, Wake, Waker};

use crate::runtime::{RuntimePaths, snapshot_lease};

struct AtNotification {
    paths: RuntimePaths,
    observed: tokio::sync::mpsc::UnboundedSender<bool>,
}

impl Wake for AtNotification {
    fn wake(self: Arc<Self>) {
        // The oneshot invokes this synchronously inside send. Checking here
        // removes the race between the receiver running and the job returning.
        let available = snapshot_lease(&self.paths, true).is_ok();
        let _ = self.observed.send(available);
    }
}

#[tokio::test]
async fn exclusive_snapshot_is_available_at_notification_on_success_and_error() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
    paths.ensure()?;
    let pool = super::connect(&paths.database_path).await?;
    for fail in [false, true] {
        let (resume, gate) = mpsc::channel();
        let (observed, mut observation) = tokio::sync::mpsc::unbounded_channel();
        let waker = Waker::from(Arc::new(AtNotification {
            paths: paths.clone(),
            observed,
        }));
        let call = pool.call(move |conn| {
            gate.recv()?;
            anyhow::ensure!(!fail, "callback failed");
            Ok(conn.query_row("SELECT 42", [], |r| r.get::<_, i64>(0))?)
        });
        tokio::pin!(call);
        // Register the probe before allowing the callback to complete.
        assert!(
            call.as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        resume.send(())?;
        assert_eq!(observation.recv().await, Some(true));
        let outcome = call.await;
        let _exclusive = snapshot_lease(&paths, true)?;
        if fail {
            assert_eq!(
                outcome.err().map(|e| e.to_string()).as_deref(),
                Some("callback failed")
            );
        } else {
            assert_eq!(outcome?, 42);
        }
    }
    Ok(())
}

#[tokio::test]
async fn cancelling_a_caller_keeps_the_lease_until_its_callback_finishes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
    paths.ensure()?;
    let pool = super::connect(&paths.database_path).await?;
    let (started, running) = tokio::sync::oneshot::channel();
    let (resume, gate) = mpsc::channel();
    let worker = pool.clone();
    let caller = tokio::spawn(async move {
        worker
            .call(move |conn| {
                let tx = conn.transaction()?;
                tx.execute("CREATE TABLE committed(value INTEGER)", [])?;
                let _ = started.send(());
                gate.recv()?;
                tx.commit()?;
                Ok(())
            })
            .await
    });
    running.await?;
    caller.abort();
    assert!(caller.await.is_err_and(|error| error.is_cancelled()));
    let contender = std::fs::File::options()
        .read(true)
        .write(true)
        .open(pool.snapshot_lock_path.as_ref())?;
    assert!(matches!(
        contender.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    resume.send(())?;
    // A subsequent worker job is a deterministic fence for the cancelled call.
    pool.call(|conn| {
        conn.execute("INSERT INTO committed VALUES(1)", [])?;
        Ok(())
    })
    .await?;
    let _exclusive = snapshot_lease(&paths, true)?;
    Ok(())
}
