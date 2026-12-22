use super::*;
use crate::{db, runtime::RuntimePaths};

const NOW: i64 = 1_800_000_000;

// These persisted keys and configured units are part of the upgrade contract.
const CASES: [(Scope, &str, i64); 8] = [
    (Scope::Post, "post", 60),
    (Scope::Reply, "reply", 60),
    (Scope::Repost, "repost", 60),
    (Scope::FailedLogin, "failed_login", 900),
    (Scope::PasswordReset, "password_reset", 900),
    (Scope::Registration, "registration", 86_400),
    (Scope::AnonymousPost, "anonymous_post", 3_600),
    (Scope::UpdateCheck, "update_check", 900),
];

fn fixture() -> anyhow::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(include_str!("../db/schema/baseline.sql"))?;
    initialize_private_history(&conn)?;
    Ok(conn)
}

fn events(conn: &Connection, scope: Scope) -> anyhow::Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM rate_limit_events WHERE scope=?",
        [scope.as_str()],
        |row| row.get(0),
    )?)
}

fn assert_boundary(conn: &Connection, now: i64) -> anyhow::Result<()> {
    for (scope, _, _) in CASES {
        for (actor, blocked) in [
            ("expired", false),
            ("boundary", true),
            ("inside", true),
            ("other", false),
        ] {
            let limit = Limit::new(scope, actor.into(), 1);
            let decision = limit.check_at(conn, now);
            if blocked {
                assert!(
                    decision.is_err_and(|err| err.is::<LimitExceeded>()),
                    "{scope:?} {actor}"
                );
            } else {
                decision?;
            }
        }
    }
    Ok(())
}

#[test]
fn pruning_keeps_the_inclusive_boundary_in_every_scope() -> anyhow::Result<()> {
    let mut conn = fixture()?;
    for (scope, key, window) in CASES {
        assert_eq!(scope.as_str(), key);
        assert_eq!(scope.window_secs(), window);
        for (actor, offset) in [("expired", -1), ("boundary", 0), ("inside", 1)] {
            record_at(&conn, scope, actor, NOW - window + offset)?;
        }
    }
    assert_boundary(&conn, NOW)?;
    prune_at(&mut conn, NOW, 0)?;
    assert_boundary(&conn, NOW)?;
    for (scope, _, _) in CASES {
        assert_eq!(events(&conn, scope)?, 2, "{scope:?}");
    }
    prune_at(&mut conn, NOW + 1, 0)?;
    for (scope, _, _) in CASES {
        assert_eq!(events(&conn, scope)?, 1, "{scope:?}");
    }
    prune_at(&mut conn, NOW + 2, 0)?;
    for (scope, _, _) in CASES {
        assert_eq!(events(&conn, scope)?, 0, "{scope:?}");
    }
    Ok(())
}

#[tokio::test]
async fn legacy_addresses_are_purged_and_new_client_throttles_are_memory_only() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
    paths.ensure()?;
    {
        let conn = Connection::open(&paths.database_path)?;
        conn.execute_batch(include_str!("../../tests/fixtures/schema-v4.sql"))?;
        record_legacy_fixture(&conn)?;
    }
    let pool = db::connect(&paths.database_path).await?;
    db::migrate(&pool).await?;
    pool.call(|conn| {
        assert_eq!(events(conn, Scope::Registration)?, 0);
        assert_eq!(events(conn, Scope::FailedLogin)?, 0);
        assert_eq!(events(conn, Scope::Post)?, 1);
        assert_eq!(
            conn.pragma_query_value(None, "temp_store", |row| row.get::<_, i64>(0))?,
            2
        );
        let limit = Limit::new(Scope::Registration, "ip:198.51.100.17".into(), 1);
        let tx = conn.transaction()?;
        admit_at(&tx, &limit, NOW)?;
        tx.rollback()?;
        limit.check_at(conn, NOW)?;
        let tx = conn.transaction()?;
        admit_at(&tx, &limit, NOW)?;
        tx.commit()?;
        assert!(
            limit
                .check_at(conn, NOW)
                .is_err_and(|err| err.is::<LimitExceeded>())
        );
        assert_eq!(events(conn, Scope::Registration)?, 0);
        Ok(())
    })
    .await?;
    drop(pool);
    let reopened = db::connect(&paths.database_path).await?;
    reopened
        .call(|conn| {
            Limit::new(Scope::Registration, "ip:198.51.100.17".into(), 1).check_at(conn, NOW)?;
            assert_eq!(events(conn, Scope::Registration)?, 0);
            assert_eq!(events(conn, Scope::Post)?, 1);
            Ok(())
        })
        .await
}

fn record_legacy_fixture(conn: &Connection) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO rate_limit_events(scope,actor,created_at) VALUES
         ('registration','ip:198.51.100.17',datetime(?1,'unixepoch')),
         ('failed_login','tor-login:legacy-record',datetime(?1,'unixepoch')),
         ('post','user:123',datetime(?1,'unixepoch'))",
        [NOW],
    )?;
    Ok(())
}

#[test]
fn atomic_admission_rolls_back_and_scopes_never_share_a_budget() -> anyhow::Result<()> {
    let mut conn = fixture()?;
    assert_eq!(Scope::ALL, CASES.map(|(scope, _, _)| scope));
    for (scope, _, window) in CASES {
        let limit = Limit::new(scope, "same-actor".into(), 1);
        let tx = conn.transaction()?;
        admit_at(&tx, &limit, NOW)?;
        tx.rollback()?;
        assert_eq!(events(&conn, scope)?, 0);
        let tx = conn.transaction()?;
        admit_at(&tx, &limit, NOW)?;
        assert!(admit_at(&tx, &limit, NOW).is_err_and(|err| err.is::<LimitExceeded>()));
        assert_eq!(events(&tx, scope)?, 1);
        tx.commit()?;
        assert!(
            limit
                .check_at(&conn, NOW + window)
                .is_err_and(|err| err.is::<LimitExceeded>())
        );
        limit.check_at(&conn, NOW + window + 1)?;
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_admission_and_legacy_wrappers_share_one_decision() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
    paths.ensure()?;
    let first = db::connect(&paths.database_path).await?;
    db::migrate(&first).await?;
    let second = db::connect(&paths.database_path).await?;
    let scope = Scope::Post;
    let window = scope.window_secs();
    let (a, b) = tokio::join!(
        check_and_record(&first, scope, "fixture", 1, window),
        Limit::new(scope, "fixture".into(), 1).check_and_record(&second),
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert!(a.and(b).is_err_and(|err| err.is::<LimitExceeded>()));
    assert!(
        ensure_under_limit(&second, scope, "fixture", 1, window)
            .await
            .is_err_and(|err| err.is::<LimitExceeded>())
    );
    for budget in [0, -1] {
        assert!(
            check_and_record(&first, scope, "blocked", budget, window)
                .await
                .is_err_and(|err| err.is::<LimitExceeded>())
        );
    }
    for invalid in [0, -1, window - 1, window + 1, i64::MAX] {
        let Err(error) = check_and_record(&first, scope, "invalid", 10, invalid).await else {
            anyhow::bail!("accepted an invalid window of {invalid} seconds");
        };
        assert!(matches!(
            error.downcast_ref::<CheckFailure>(),
            Some(CheckFailure::InvalidWindow)
        ));
        assert!(!error.is::<LimitExceeded>());
    }
    let count = first.call(move |conn| events(conn, scope)).await?;
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn failed_pruning_rolls_back_before_the_next_pass() -> anyhow::Result<()> {
    let mut conn = fixture()?;
    for scope in Scope::ALL {
        record_at(&conn, scope, "old", NOW - scope.window_secs() - 1)?;
    }
    conn.execute_batch(
        "CREATE TEMP TRIGGER fail_pruning BEFORE DELETE ON rate_limit_events
         WHEN OLD.scope='registration' BEGIN SELECT RAISE(ABORT,'fixture interrupted'); END;",
    )?;
    assert!(prune_at(&mut conn, NOW, 0).is_err());
    for scope in Scope::ALL {
        assert_eq!(events(&conn, scope)?, 1);
    }
    conn.execute_batch("DROP TRIGGER fail_pruning")?;
    prune_at(&mut conn, NOW, 0)?;
    for scope in Scope::ALL {
        assert_eq!(events(&conn, scope)?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn inaccessible_store_and_ignored_writes_fail_closed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = RuntimePaths::from_data_dir(dir.path().join("data"));
    paths.ensure()?;
    let pool = db::connect(&paths.database_path).await?;
    db::migrate(&pool).await?;
    let request = || Limit::new(Scope::Reply, "fixture".into(), 3);
    {
        let _exclusive = crate::runtime::snapshot_lease(&paths, true)?;
        let Err(error) = request().check_and_record(&pool).await else {
            anyhow::bail!("admitted a request during an exclusive snapshot");
        };
        assert!(matches!(
            error.downcast_ref::<CheckFailure>(),
            Some(CheckFailure::Unavailable)
        ));
    }
    pool.call(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER ignore_event BEFORE INSERT ON rate_limit_events
            BEGIN SELECT RAISE(IGNORE); END;",
        )?;
        Ok(())
    })
    .await?;
    let Err(error) = request().check_and_record(&pool).await else {
        anyhow::bail!("admitted a request without recording its event");
    };
    assert!(matches!(
        error.downcast_ref::<CheckFailure>(),
        Some(CheckFailure::Unavailable)
    ));
    assert_eq!(pool.call(|conn| events(conn, Scope::Reply)).await?, 0);
    Ok(())
}
