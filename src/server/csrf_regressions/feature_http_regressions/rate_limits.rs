//! Exercise real admission paths with a private SQLite fixture.

use super::*;
use crate::rate_limit::{self, CheckFailure, Scope};

fn assert_unavailable((status, response): &(u16, String)) {
    assert_eq!(*status, 503, "{response}");
    assert!(response.contains("Please retry shortly"));
    assert!(response.contains("cache-control: no-store"));
    for private in [
        "internal-fixture",
        "rate_limit_events",
        "SQLITE",
        "no such table",
        "rate limit exceeded",
    ] {
        assert!(!response.contains(private), "{private}");
    }
}

fn post_form(f: &Fixture) -> Vec<u8> {
    multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("text", "one request".into()),
            ("post_key", "budget-fixture".into()),
        ],
        None,
    )
}

#[tokio::test]
async fn failed_login_throttles_a_forwarded_address_without_persisting_it() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.moderation.failed_login_attempts_per_15m = 1;
    let mut f = Fixture::with_settings(settings).await?;
    let login = b"username=csrfuser&password=incorrect-password";
    let request_headers =
        |addr| format!("{FORM}Origin: http://{addr}\r\nX-Forwarded-For: 198.51.100.17\r\n");
    let headers = request_headers(f.address);
    let (status, _) = raw(&f, "POST", "/login", None, login, &headers).await?;
    assert_eq!(status, 401);
    assert_eq!(f.count("rate_limit_events").await?, 0);
    f.state
        .pool
        .call(|conn| {
            let matched = conn.query_row(
                "SELECT COUNT(*) FROM temp.private_rate_limit_events
             WHERE scope='failed_login' AND actor='ip:198.51.100.17'",
                [],
                |row| row.get::<_, i64>(0),
            )?;
            assert_eq!(matched, 1);
            Ok(())
        })
        .await?;
    let (status, body) = raw(&f, "POST", "/login", None, login, &headers).await?;
    assert_eq!(status, 429);
    assert!(!String::from_utf8(body)?.contains("198.51.100.17"));
    f.restart().await?;
    let (status, _) = raw(
        &f,
        "POST",
        "/login",
        None,
        login,
        &request_headers(f.address),
    )
    .await?;
    assert_eq!(status, 401);
    assert_eq!(f.count("rate_limit_events").await?, 0);
    Ok(())
}

#[tokio::test]
async fn exhausted_budgets_and_unavailable_checks_have_distinct_responses() -> anyhow::Result<()> {
    let f = Fixture::new(30, 1).await?;
    let pool = &f.state.pool;
    let user = f.user_id;
    pool.call(move |conn| {
        conn.execute("UPDATE users SET is_admin=1 WHERE id=?", [user])?;
        Ok(())
    })
    .await?;
    rate_limit::record(pool, Scope::Post, &user_actor(user)).await?;
    for _ in 0..5 {
        rate_limit::record(pool, Scope::UpdateCheck, &user.to_string()).await?;
    }
    let body = post_form(&f);
    let csrf = format!("csrf={}", f.session.csrf_token);
    let route = "/admin/updates/check";
    for (status, response) in [
        f.request("POST", "/posts", &body, MULTIPART).await?,
        f.form(route, &csrf, "").await?,
    ] {
        assert_eq!(status, 429);
        assert!(response.contains("rate limit exceeded"));
    }
    assert_eq!(f.count("rate_limit_events").await?, 6);
    let Err(invalid) = rate_limit::check_and_record(pool, Scope::Post, "fixture", 1, 0).await
    else {
        anyhow::bail!("accepted an empty rate window");
    };
    assert!(matches!(
        invalid.downcast_ref::<CheckFailure>(),
        Some(CheckFailure::InvalidWindow)
    ));
    let response = AppError::from(invalid).into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let message = String::from_utf8(
        axum::body::to_bytes(response.into_body(), 1_000_000)
            .await?
            .to_vec(),
    )?;
    assert!(!message.contains("window does not match"));
    assert_eq!(f.count("rate_limit_events").await?, 6);

    pool.call(|conn| {
        conn.execute_batch(
            "ALTER TABLE main.rate_limit_events RENAME TO unavailable_history;
             DROP TABLE temp.private_rate_limit_events;",
        )?;
        Ok(())
    })
    .await?;
    assert_unavailable(&f.request("POST", "/posts", &body, MULTIPART).await?);
    assert_unavailable(&f.form(route, &csrf, "").await?);
    assert_unavailable(
        &f.request("POST", "/settings/import", &body, MULTIPART)
            .await?,
    );
    let origin = format!("{FORM}Origin: http://{}\r\n", f.address);
    for (path, form) in [
        (
            "/register",
            format!("username=newuser&password={PASSWORD}&confirm_password={PASSWORD}"),
        ),
        ("/login", format!("username=csrfuser&password={PASSWORD}")),
    ] {
        let (status, data) = raw(&f, "POST", path, None, form.as_bytes(), &origin).await?;
        assert_unavailable(&(status, String::from_utf8(data)?));
    }
    assert_eq!(f.count("users").await?, 1);
    assert_eq!(f.count("sessions").await?, 1);
    assert_eq!(f.count("posts").await?, 0);
    assert_eq!(f.count("post_requests").await?, 0);
    assert_eq!(f.count("unavailable_history").await?, 6);
    assert!(f.state.update_discovery.lock().await.is_none());
    Ok(())
}

#[tokio::test]
async fn rejected_event_writes_admit_no_content_and_retry_only_once() -> anyhow::Result<()> {
    use social::drafts::{self, DraftInput};

    let f = Fixture::new(30, 3).await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let owner = auth::register_user(pool, settings, "owner", PASSWORD, false).await?;
    let id = social::create_post(pool, settings, Some(owner), "source", None, &[]).await?;
    let draft = drafts::save(
        pool,
        settings,
        f.user_id,
        DraftInput {
            text: "scheduled".into(),
            scheduled_at: Some(chrono::Utc::now().timestamp()),
            ..DraftInput::default()
        },
    )
    .await?;
    let fields = format!("csrf={}&text=quote", f.session.csrf_token);
    let body = post_form(&f);
    let archive = f.archive().await?;
    let (import, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("archive", Some("fixture.tar.gz"), &archive),
    ]);
    let files = f.files()?;
    pool.call(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER fail_event BEFORE INSERT ON rate_limit_events
             BEGIN SELECT RAISE(ABORT,'internal-fixture'); END;",
        )?;
        Ok(())
    })
    .await?;
    assert_unavailable(&f.request("POST", "/posts", &body, MULTIPART).await?);
    assert_unavailable(
        &f.request("POST", "/settings/import", &import, headers)
            .await?,
    );
    for action in ["repost", "quote"] {
        assert_unavailable(
            &f.form(&format!("/posts/{id}/{action}"), &fields, "")
                .await?,
        );
    }
    let Err(error) = drafts::publish(pool, settings, draft).await else {
        anyhow::bail!("published despite an unavailable event store");
    };
    assert!(matches!(
        error.downcast_ref::<CheckFailure>(),
        Some(CheckFailure::Unavailable)
    ));
    assert_eq!(drafts::list(pool, f.user_id).await?[0].status, "scheduled");
    assert_eq!(f.count("posts").await?, 1);
    for table in [
        "account_imports",
        "post_requests",
        "notifications",
        "reposts",
        "rate_limit_events",
    ] {
        assert_eq!(f.count(table).await?, 0, "{table}");
    }
    assert_eq!(f.files()?, files);
    pool.call(|conn| {
        conn.execute_batch("DROP TRIGGER fail_event")?;
        Ok(())
    })
    .await?;
    for _ in 0..2 {
        assert_eq!(f.request("POST", "/posts", &body, MULTIPART).await?.0, 303);
        assert!(drafts::publish(pool, settings, draft).await?.is_some());
    }
    assert_eq!(f.count("posts").await?, 3);
    assert_eq!(f.count("post_requests").await?, 1);
    assert_eq!(f.quota().await?, 2);
    Ok(())
}
