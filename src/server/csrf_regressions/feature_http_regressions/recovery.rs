//! Recovery phrases through the production router, with synthetic accounts.

use super::*;
use crate::recovery;
use rate_limit::Scope;
use std::io::Read as _;

const NEW_PASSWORD: &str = "synthetic-replacement-password";
const WRONG: &str =
    "abandon ability able about above absent absorb abstract absurd abuse access zoo";

fn encode(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

fn shown_phrase(page: &str) -> anyhow::Result<String> {
    page.split_once(r#"data-testid="recovery-phrase">"#)
        .and_then(|(_, rest)| rest.split_once("</p>"))
        .map(|(phrase, _)| phrase.to_owned())
        .context("no phrase shown")
}

fn text(result: anyhow::Result<(u16, Vec<u8>)>) -> anyhow::Result<(u16, String)> {
    let (status, body) = result?;
    Ok((status, String::from_utf8(body)?))
}

fn open_settings() -> Settings {
    let mut settings = Settings::default();
    settings.moderation.failed_login_attempts_per_15m = 1_000;
    settings
}

impl Fixture {
    /// Submits the setup form as rendered for the current enrollment.
    async fn submit_issue(&self, password: &str) -> anyhow::Result<(u16, String)> {
        let (status, page) = self
            .request("GET", "/settings/recovery-phrase", &[], "")
            .await?;
        assert_eq!(status, 200);
        let replaces = hidden_value(&page, "replaces")?;
        self.issue_form(password, &replaces).await
    }

    async fn issue_form(&self, password: &str, replaces: &str) -> anyhow::Result<(u16, String)> {
        let fields = encode(&[
            ("csrf", &self.session.csrf_token),
            ("current_password", password),
            ("replaces", replaces),
        ]);
        self.form("/settings/recovery-phrase", &fields, "").await
    }

    /// Reads the enrollment that the setup page's forms currently act on.
    async fn shown_issue_id(&self) -> anyhow::Result<String> {
        let (_, page) = self
            .request("GET", "/settings/recovery-phrase", &[], "")
            .await?;
        hidden_value(&page, "replaces")
    }

    async fn disable_form(&self, password: &str, issue_id: &str) -> anyhow::Result<(u16, String)> {
        let fields = encode(&[
            ("csrf", &self.session.csrf_token),
            ("current_password", password),
            ("issue_id", issue_id),
        ]);
        self.form("/settings/recovery-phrase/disable", &fields, "")
            .await
    }

    async fn enroll(&self, password: &str) -> anyhow::Result<String> {
        let (status, page) = self.submit_issue(password).await?;
        assert_eq!(status, 200);
        shown_phrase(&page)
    }

    /// A signed-out browser submitting the reset form.
    async fn reset(&self, user: &str, phrase: &str, new: &str) -> anyhow::Result<(u16, String)> {
        self.reset_from(user, phrase, new, "").await
    }

    async fn reset_from(
        &self,
        user: &str,
        phrase: &str,
        new: &str,
        headers: &str,
    ) -> anyhow::Result<(u16, String)> {
        let fields = encode(&[
            ("username", user),
            ("recovery_phrase", phrase),
            ("new_password", new),
            ("confirm_new_password", new),
        ]);
        let headers = format!("{FORM}Origin: http://{}\r\n{headers}", self.address);
        text(
            raw(
                self,
                "POST",
                "/reset-password",
                None,
                fields.as_bytes(),
                &headers,
            )
            .await,
        )
    }

    async fn login_status(&self, user: &str, password: &str) -> anyhow::Result<u16> {
        let fields = encode(&[("username", user), ("password", password)]);
        let headers = format!("{FORM}Origin: http://{}\r\n", self.address);
        Ok(
            raw(self, "POST", "/login", None, fields.as_bytes(), &headers)
                .await?
                .0,
        )
    }

    async fn sql(&self, sql: &'static str) -> anyhow::Result<()> {
        self.state
            .pool
            .call(move |conn| Ok(conn.execute_batch(sql)?))
            .await
    }

    async fn number(&self, sql: &'static str) -> anyhow::Result<i64> {
        self.state
            .pool
            .call(move |conn| Ok(conn.query_row(sql, [], |row| row.get(0))?))
            .await
    }
}

#[tokio::test]
async fn opt_in_rotation_and_disable_need_the_password_and_invalidate_old_phrases()
-> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    // An account that existed before opting in keeps its password throughout.
    assert_eq!(f.count("recovery_phrases").await?, 0);
    let (_, settings) = f.request("GET", "/settings", &[], "").await?;
    assert!(settings.contains("Recovery is off for this account."));
    assert_eq!(f.submit_issue("not-the-password").await?.0, 401);
    for csrf in ["", "wrong"] {
        for path in [
            "/settings/recovery-phrase",
            "/settings/recovery-phrase/disable",
        ] {
            let fields = encode(&[
                ("csrf", csrf),
                ("current_password", PASSWORD),
                ("replaces", ""),
                ("issue_id", ""),
            ]);
            assert_eq!(f.form(path, &fields, "").await?.0, 403);
        }
    }
    assert_eq!(f.count("recovery_phrases").await?, 0);

    let first = f.enroll(PASSWORD).await?;
    assert_eq!(first.split(' ').count(), 12);
    assert_eq!(f.login_status("csrfuser", PASSWORD).await?, 303);
    // Shown at issuance only.
    for page in ["/settings", "/settings/recovery-phrase", "/reset-password"] {
        let (status, body) = f.request("GET", page, &[], "").await?;
        assert_eq!(status, 200);
        assert!(!body.contains(&first), "{page}");
    }
    let (_, settings) = f.request("GET", "/settings", &[], "").await?;
    assert!(settings.contains("Recovery is on. Your phrase was created "));

    let second = f.enroll(PASSWORD).await?;
    assert_ne!(first, second);
    assert_eq!(f.count("recovery_phrases").await?, 1);
    assert_eq!(f.reset("csrfuser", &first, NEW_PASSWORD).await?.0, 401);

    for (password, status, remaining) in [("not-the-password", 401, 1), (PASSWORD, 303, 0)] {
        let shown = f.shown_issue_id().await?;
        assert_eq!(f.disable_form(password, &shown).await?.0, status);
        assert_eq!(f.count("recovery_phrases").await?, remaining);
    }
    assert_eq!(f.reset("csrfuser", &second, NEW_PASSWORD).await?.0, 401);
    assert_eq!(f.login_status("csrfuser", PASSWORD).await?, 303);

    // Turning it on again works, and only the latest phrase resets.
    let third = f.enroll(PASSWORD).await?;
    assert_eq!(f.reset("csrfuser", &third, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn a_repeated_setup_submission_cannot_silently_replace_the_shown_phrase() -> anyhow::Result<()>
{
    let f = Fixture::with_settings(open_settings()).await?;
    // A double click without JavaScript sends the same form twice.
    let (one, two) = tokio::try_join!(f.issue_form(PASSWORD, ""), f.issue_form(PASSWORD, ""))?;
    let mut statuses = [one.0, two.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409]);
    let (shown, refused) = if one.0 == 200 { (one, two) } else { (two, one) };
    assert!(refused.1.contains("no new phrase was created"));
    assert!(shown_phrase(&refused.1).is_err());
    // Reloading the result page repeats it once more.
    assert_eq!(f.issue_form(PASSWORD, "").await?.0, 409);
    let phrase = shown_phrase(&shown.1)?;
    assert_eq!(f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn an_old_tab_cannot_turn_off_a_newer_phrase() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let first = f.enroll(PASSWORD).await?;
    let old_tab = f.shown_issue_id().await?;
    // Another tab replaces the phrase while the first one stays open.
    let second = f.enroll(PASSWORD).await?;
    assert_ne!(first, second);
    let (status, response) = f.disable_form(PASSWORD, &old_tab).await?;
    assert_eq!(status, 409);
    assert!(response.contains("nothing was turned off"));
    assert_eq!(f.count("recovery_phrases").await?, 1);

    // The page that came back is current, so its form works.
    let fresh = response
        .split_once(r#"action="/settings/recovery-phrase/disable""#)
        .map(|(_, form)| form.to_owned())
        .context("no disable form")?;
    let fresh = hidden_value(&fresh, "issue_id")?;
    assert_eq!(f.disable_form(PASSWORD, &fresh).await?.0, 303);
    assert_eq!(f.count("recovery_phrases").await?, 0);
    assert_eq!(f.reset("csrfuser", &second, NEW_PASSWORD).await?.0, 401);

    // A phrase that survived an old tab's request still resets the password.
    let third = f.enroll(PASSWORD).await?;
    assert_eq!(f.disable_form(PASSWORD, &old_tab).await?.0, 409);
    assert_eq!(f.disable_form(PASSWORD, "").await?.0, 409);
    assert_eq!(f.reset("csrfuser", &third, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn recovery_works_for_an_empty_password_when_the_minimum_is_zero() -> anyhow::Result<()> {
    let mut settings = open_settings();
    settings.accounts.min_password_length = 0;
    let f = Fixture::with_settings(settings).await?;
    auth::change_password(
        &f.state.pool,
        &f.state.settings,
        f.user_id,
        PASSWORD,
        "",
        "",
        Some(&f.session.token),
    )
    .await?;
    // A browser must be willing to submit the field empty.
    let can_be_empty = async |field: &str| {
        let (_, page) = f
            .request("GET", "/settings/recovery-phrase", &[], "")
            .await?;
        let input = page
            .split_once(&format!(r#"<input id="{field}""#))
            .and_then(|(_, rest)| rest.split_once('>'))
            .context("missing password field")?
            .0;
        anyhow::Ok(!input.contains("required") && !input.contains("minlength"))
    };
    assert!(can_be_empty("recovery_password").await?);
    assert_eq!(f.submit_issue(PASSWORD).await?.0, 401);
    let phrase = f.enroll("").await?;

    assert!(can_be_empty("disable_recovery_password").await?);
    let shown = f.shown_issue_id().await?;
    assert_eq!(f.disable_form(PASSWORD, &shown).await?.0, 401);
    assert_eq!(f.count("recovery_phrases").await?, 1);
    assert_eq!(f.disable_form("", &shown).await?.0, 303);
    assert_eq!(f.reset("csrfuser", &phrase, "").await?.0, 401);

    // The reset itself can also choose an empty password under this setting.
    let phrase = f.enroll("").await?;
    assert_eq!(f.reset("csrfuser", &phrase, "").await?.0, 303);
    assert_eq!(f.login_status("csrfuser", "").await?, 303);
    Ok(())
}

#[tokio::test]
async fn a_page_failure_never_stores_a_phrase_nobody_saw() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let phrase = f.enroll(PASSWORD).await?;
    let (_, page) = f
        .request("GET", "/settings/recovery-phrase", &[], "")
        .await?;
    let replaces = hidden_value(&page, "replaces")?;
    // Only the page around the phrase needs this table.
    f.sql("ALTER TABLE notifications RENAME TO unavailable")
        .await?;
    assert_eq!(f.issue_form(PASSWORD, &replaces).await?.0, 500);
    f.sql("ALTER TABLE unavailable RENAME TO notifications")
        .await?;
    // The phrase the user still holds keeps working.
    assert_eq!(f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn a_password_change_reminds_enrolled_users_that_the_phrase_still_works() -> anyhow::Result<()>
{
    const REMINDER: &str = r#"data-testid="recovery-still-on""#;
    let f = Fixture::with_settings(open_settings()).await?;
    let change = async |current: &str, new: &str| {
        let fields = encode(&[
            ("csrf", &f.session.csrf_token),
            ("current_password", current),
            ("new_password", new),
            ("confirm_new_password", new),
        ]);
        let (status, response) = f.form("/settings/password", &fields, "").await?;
        assert_eq!(status, 303);
        assert!(response.contains("location: /settings?saved=password#password\r\n"));
        let (_, page) = f
            .request("GET", "/settings?saved=password", &[], "")
            .await?;
        assert!(page.contains("Password changed."));
        anyhow::Ok(page)
    };
    // Accounts without a phrase see only the usual confirmation.
    assert!(!change(PASSWORD, NEW_PASSWORD).await?.contains(REMINDER));
    let phrase = f.enroll(NEW_PASSWORD).await?;
    let page = change(NEW_PASSWORD, PASSWORD).await?;
    assert!(page.contains(REMINDER));
    assert!(!page.contains(&phrase));
    // It belongs to the password change, not to every visit or other saves.
    for path in ["/settings", "/settings?saved=username"] {
        let (_, page) = f.request("GET", path, &[], "").await?;
        assert!(!page.contains(REMINDER), "{path}");
    }
    // The reminder is true.
    assert_eq!(f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn a_correct_phrase_resets_once_and_revokes_every_session() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let other = auth::create_session(&f.state.pool, f.user_id).await?;
    let phrase = f.enroll(PASSWORD).await?;
    // Never a login credential.
    assert_eq!(f.login_status("csrfuser", &phrase).await?, 401);

    let (status, response) = f.reset(" CsrfUser ", &phrase, NEW_PASSWORD).await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /login?reset=1\r\n"));
    // A fresh login is required: the reset does not sign anyone in.
    assert!(!response.contains("set-cookie"));
    assert_eq!(
        f.number("SELECT COUNT(*) FROM sessions WHERE revoked_at IS NULL")
            .await?,
        0
    );
    for session in [&f.session.token, &other.token] {
        let (status, _) = raw(&f, "GET", "/settings", Some(session), &[], "").await?;
        assert_eq!(status, 401);
    }
    assert_eq!(f.count("recovery_phrases").await?, 0);
    assert_eq!(f.login_status("csrfuser", PASSWORD).await?, 401);
    assert_eq!(f.login_status("csrfuser", NEW_PASSWORD).await?, 303);

    // Replay changes nothing.
    assert_eq!(f.reset("csrfuser", &phrase, PASSWORD).await?.0, 401);
    assert_eq!(f.login_status("csrfuser", NEW_PASSWORD).await?, 303);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_resets_succeed_exactly_once() -> anyhow::Result<()> {
    const ATTEMPTS: usize = 6;
    let f = Arc::new(Fixture::with_settings(open_settings()).await?);
    let phrase = f.enroll(PASSWORD).await?;
    // No request may write until all of them have verified the same phrase.
    f.state
        .recovery_reset_barrier
        .get_or_init(|| tokio::sync::Barrier::new(ATTEMPTS));
    let mut tasks = tokio::task::JoinSet::new();
    for attempt in 0..ATTEMPTS {
        let (f, phrase) = (f.clone(), phrase.clone());
        tasks.spawn(async move {
            let password = format!("{NEW_PASSWORD}-{attempt}");
            let (status, _) = f.reset("csrfuser", &phrase, &password).await?;
            anyhow::Ok((status, password))
        });
    }
    let mut winners = Vec::new();
    let mut refused = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let (status, password) = result??;
        if status == 303 {
            winners.push(password);
        } else {
            assert_eq!(status, 401);
            refused.push(password);
        }
    }
    assert_eq!((winners.len(), refused.len()), (1, ATTEMPTS - 1));
    assert_eq!(f.count("recovery_phrases").await?, 0);
    assert_eq!(f.login_status("csrfuser", &winners[0]).await?, 303);
    for password in &refused {
        assert_eq!(f.login_status("csrfuser", password).await?, 401);
    }
    Ok(())
}

#[tokio::test]
async fn refusals_do_not_reveal_accounts_or_enrollment() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let mut phrases = std::collections::BTreeMap::new();
    for name in ["enrolled", "suspends", "deleting", "replayed", "nophrase"] {
        let id = auth::register_user(pool, settings, name, PASSWORD, false).await?;
        if name != "nophrase" {
            let recovery::Issue::Issued(phrase) = recovery::issue(pool, id, PASSWORD, "").await?
            else {
                anyhow::bail!("not enrolled");
            };
            phrases.insert(name, phrase.as_str().to_owned());
        }
    }
    assert_eq!(
        f.reset("replayed", &phrases["replayed"], NEW_PASSWORD)
            .await?
            .0,
        303
    );
    f.sql(
        "UPDATE users SET is_suspended=1 WHERE username='suspends';
         UPDATE users SET is_deleted=1 WHERE username='deleting';",
    )
    .await?;
    let normalize = |response: &str, name: &str| {
        response
            .lines()
            .filter(|line| !line.starts_with("date:"))
            .map(|line| line.replace(name, "USERNAME"))
            .collect::<Vec<_>>()
    };
    let (status, wrong) = f.reset("enrolled", WRONG, NEW_PASSWORD).await?;
    assert_eq!(status, 401);
    let expected = normalize(&wrong, "enrolled");
    for (name, phrase) in [
        ("missing1", WRONG),
        ("missing1", phrases["enrolled"].as_str()),
        ("nophrase", WRONG),
        ("suspends", phrases["suspends"].as_str()),
        ("deleting", phrases["deleting"].as_str()),
        ("replayed", phrases["replayed"].as_str()),
    ] {
        let (status, response) = f.reset(name, phrase, NEW_PASSWORD).await?;
        assert_eq!(status, 401, "{name}");
        assert_eq!(normalize(&response, name), expected, "{name}");
        assert!(!response.contains(phrase));
    }
    // Malformed text gets its own answer, for every kind of account.
    let (status, malformed) = f.reset("enrolled", "too short", NEW_PASSWORD).await?;
    assert_eq!(status, 400);
    for name in ["missing1", "nophrase", "suspends"] {
        let (status, response) = f.reset(name, "too short", NEW_PASSWORD).await?;
        assert_eq!(status, 400);
        assert_eq!(
            normalize(&response, name),
            normalize(&malformed, "enrolled")
        );
    }
    // A refused suspended account keeps its phrase for when it is reinstated.
    f.sql("UPDATE users SET is_suspended=0").await?;
    assert_eq!(
        f.reset("suspends", &phrases["suspends"], NEW_PASSWORD)
            .await?
            .0,
        303
    );
    Ok(())
}

#[tokio::test]
async fn every_refusal_waits_for_an_argon2_check() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    for name in ["enrolled", "suspends"] {
        let id = auth::register_user(pool, settings, name, PASSWORD, false).await?;
        assert!(matches!(
            recovery::issue(pool, id, PASSWORD, "").await?,
            recovery::Issue::Issued(_)
        ));
    }
    f.sql("UPDATE users SET is_suspended=1 WHERE username='suspends'")
        .await?;
    // With every hashing slot taken, an answer that skipped the check would
    // still arrive. The waiting requests then finish once slots are free.
    let slots = auth::occupy_password_work().await?;
    let names = ["enrolled", "suspends", "csrfuser", "missing"];
    let mut requests = Box::pin(async {
        tokio::join!(
            f.reset(names[0], WRONG, NEW_PASSWORD),
            f.reset(names[1], WRONG, NEW_PASSWORD),
            f.reset(names[2], WRONG, NEW_PASSWORD),
            f.reset(names[3], WRONG, NEW_PASSWORD),
        )
    });
    let mut early = 0;
    for name in names {
        let one = f.reset(name, WRONG, NEW_PASSWORD);
        if tokio::time::timeout(std::time::Duration::from_millis(400), one)
            .await
            .is_ok()
        {
            early += 1;
        }
    }
    assert_eq!(early, 0);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut requests)
            .await
            .is_err()
    );
    drop(slots);
    for response in <[_; 4]>::from(requests.await) {
        assert_eq!(response?.0, 401);
    }
    Ok(())
}

#[tokio::test]
async fn attempts_are_limited_equally_and_only_in_memory() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.moderation.failed_login_attempts_per_15m = 2;
    let f = Fixture::with_settings(settings).await?;
    let phrase = f.enroll(PASSWORD).await?;
    let from = |last: u8| format!("X-Forwarded-For: 198.51.100.{last}\r\n");
    let mut limited = Vec::new();
    // An enrolled account, an unknown one, and text that is not a phrase.
    for (host, name, submitted, status) in [
        (17, "csrfuser", WRONG, 401),
        (18, "missing1", WRONG, 401),
        (19, "csrfuser", "not a phrase", 400),
        (20, "missing1", "not a phrase", 400),
    ] {
        for _ in 0..2 {
            let (code, _) = f
                .reset_from(name, submitted, NEW_PASSWORD, &from(host))
                .await?;
            assert_eq!(code, status);
        }
        let (code, response) = f
            .reset_from(name, submitted, NEW_PASSWORD, &from(host))
            .await?;
        assert_eq!(code, 429);
        assert!(!response.contains("198.51.100."));
        limited.push(
            response
                .lines()
                .filter(|line| !line.starts_with("date:"))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        );
    }
    assert!(limited.windows(2).all(|pair| pair[0] == pair[1]));
    // The right phrase is refused too while the address is over its limit, and
    // is not used up. Failed resets do not consume the login budget.
    let blocked = f
        .reset_from("csrfuser", &phrase, NEW_PASSWORD, &from(17))
        .await?;
    assert_eq!(blocked.0, 429);
    assert_eq!(f.login_status("csrfuser", PASSWORD).await?, 303);

    // Parallel guesses cannot outrun the count.
    let headers = from(21);
    let guess = || f.reset_from("csrfuser", WRONG, NEW_PASSWORD, &headers);
    let (first, second, third, fourth) = tokio::try_join!(guess(), guess(), guess(), guess())?;
    let mut statuses = [first.0, second.0, third.0, fourth.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [401, 401, 429, 429]);

    let done = f
        .reset_from("csrfuser", &phrase, NEW_PASSWORD, &from(22))
        .await?;
    assert_eq!(done.0, 303);
    assert_eq!(f.count("main.rate_limit_events").await?, 0);
    assert_eq!(
        f.number(
            "SELECT COUNT(*) FROM temp.private_rate_limit_events
             WHERE scope='password_reset' AND actor GLOB 'ip:198.51.100.*'"
        )
        .await?,
        11
    );
    for file in database_files(&f)? {
        assert!(!contains(&file, b"198.51.100."));
    }
    Ok(())
}

#[tokio::test]
async fn onion_attempts_are_limited_by_name_without_storing_it() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.moderation.failed_login_attempts_per_15m = 2;
    let mut f = Fixture::with_settings(settings).await?;
    f.task.abort();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    f.address = listener.local_addr()?;
    let app = router(f.state.clone())
        .layer(Extension(csrf::OnionTransport))
        .into_make_service_with_connect_info::<SocketAddr>();
    f.task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    for name in ["csrfuser", "missing1"] {
        for expected in [401, 401, 429] {
            assert_eq!(f.reset(name, WRONG, NEW_PASSWORD).await?.0, expected);
        }
    }
    assert_eq!(f.count("main.rate_limit_events").await?, 0);
    assert_eq!(
        f.number(
            "SELECT COUNT(*) FROM temp.private_rate_limit_events
             WHERE scope='password_reset' AND actor GLOB 'tor-login:*'"
        )
        .await?,
        4
    );
    let hash = auth::hash_token("csrfuser");
    for file in database_files(&f)? {
        assert!(!contains(&file, hash.as_bytes()));
    }
    rate_limit::prune_expired(&f.state.pool).await?;
    let limit = |scope| rate_limit::Limit::new(scope, format!("tor-login:{hash}"), 2);
    assert!(
        limit(Scope::PasswordReset)
            .preflight(&f.state.pool)
            .await
            .is_err()
    );
    // Someone else's failed resets do not lock the owner out of logging in.
    limit(Scope::FailedLogin).preflight(&f.state.pool).await?;
    Ok(())
}

fn database_files(f: &Fixture) -> anyhow::Result<Vec<Vec<u8>>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&f.state.paths.db_dir)? {
        let path = entry?.path();
        // SQLite holds byte-range locks on the shared-memory index.
        if path
            .extension()
            .is_none_or(|extension| extension != "sqlite3-shm")
        {
            files.push(std::fs::read(path)?);
        }
    }
    assert!(files.iter().any(|file| contains(file, b"csrfuser")));
    Ok(files)
}

fn contains(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

#[tokio::test]
async fn account_restrictions_and_admin_recovery_survive_a_reset() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let phrase = f.enroll(PASSWORD).await?;
    // The operator's command still works alone and leaves the phrase alone.
    f.grant_admin().await?;
    admin::reset_admin_password(
        &f.state.pool,
        &f.state.settings,
        "csrfuser",
        "operator-set-one",
    )
    .await?;
    assert_eq!(f.login_status("csrfuser", "operator-set-one").await?, 303);
    assert_eq!(f.count("recovery_phrases").await?, 1);

    identity::require_password_reset(&f.state.pool, f.user_id, f.user_id).await?;
    account::request_deletion(&f.state.pool, &f.state.settings, f.user_id).await?;
    instance::save_maintenance(&f.state.pool, true, "closed").await?;
    // Setup is not available to a restricted account.
    let (status, response) = f
        .request("GET", "/settings/recovery-phrase", &[], "")
        .await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /settings/password?required=1"));
    // Someone still signed in who forgot the password can reach the reset form.
    assert_eq!(f.request("GET", "/reset-password", &[], "").await?.0, 200);
    let fields = encode(&[
        ("username", "csrfuser"),
        ("recovery_phrase", &phrase),
        ("new_password", NEW_PASSWORD),
        ("confirm_new_password", NEW_PASSWORD),
    ]);
    let origin = format!("Origin: http://{}\r\n", f.address);
    assert_eq!(f.form("/reset-password", &fields, &origin).await?.0, 303);

    // Both restrictions are still in force after logging in again.
    let session = auth::login(&f.state.pool, "csrfuser", NEW_PASSWORD)
        .await?
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let (status, response) = text(raw(&f, "GET", "/home", Some(&session.token), &[], "").await)?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /settings/password?required=1"));
    assert!(
        account::deletion_status(&f.state.pool, f.user_id)
            .await?
            .is_some()
    );
    // While deletion is pending, setup stays read-only like other settings.
    f.sql("UPDATE users SET must_change_password=0").await?;
    let fields = encode(&[
        ("csrf", &session.csrf_token),
        ("current_password", NEW_PASSWORD),
        ("replaces", ""),
    ]);
    let (status, _) = raw(
        &f,
        "POST",
        "/settings/recovery-phrase",
        Some(&session.token),
        fields.as_bytes(),
        FORM,
    )
    .await?;
    assert_eq!(status, 403);
    assert_eq!(f.count("recovery_phrases").await?, 0);
    Ok(())
}

#[tokio::test]
async fn permanent_deletion_removes_the_verifier() -> anyhow::Result<()> {
    for scheduled in [false, true] {
        let f = Fixture::new(30, 5).await?;
        let phrase = f.enroll(PASSWORD).await?;
        // The explicit scrub must not rely on cascading foreign keys.
        f.sql("PRAGMA foreign_keys=OFF").await?;
        if scheduled {
            account::request_deletion(&f.state.pool, &f.state.settings, f.user_id).await?;
            f.sql("UPDATE users SET deletion_scheduled_at=datetime('now','-1 second')")
                .await?;
            assert_eq!(
                account::finalize_due_deletions(&f.state.pool, &f.state.paths).await?,
                1
            );
        } else {
            account::delete_account(&f.state.pool, &f.state.paths, f.user_id, PASSWORD).await?;
        }
        assert_eq!(f.count("recovery_phrases").await?, 0);
        assert_eq!(f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.0, 401);
        assert_eq!(f.count("users").await?, 0);
    }
    Ok(())
}

#[tokio::test]
async fn invalid_submissions_change_nothing_and_any_whitespace_works() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let phrase = f.enroll(PASSWORD).await?;
    let origin = format!("Origin: http://{}\r\n", f.address);
    for (new, confirm, message) in [
        (
            NEW_PASSWORD,
            "something else",
            "The passwords do not match.",
        ),
        ("short", "short", "password is too short"),
        (
            "has\ncontrols here",
            "has\ncontrols here",
            "control characters",
        ),
    ] {
        let fields = encode(&[
            ("username", "csrfuser"),
            ("recovery_phrase", &phrase),
            ("new_password", new),
            ("confirm_new_password", confirm),
        ]);
        let headers = format!("{FORM}{origin}");
        let (status, body) = text(
            raw(
                &f,
                "POST",
                "/reset-password",
                None,
                fields.as_bytes(),
                &headers,
            )
            .await,
        )?;
        assert_eq!(status, 400);
        assert!(body.contains(message), "{message}");
        assert!(body.contains(r#"value="csrfuser""#));
        // The phrase is not written back into a page.
        assert!(!body.contains(&phrase));
    }
    let oversized = format!("{phrase}{}", "\n".repeat(recovery::MAX_INPUT_BYTES));
    let extra = format!("{phrase} zoo");
    let missing = phrase
        .rsplit_once(' ')
        .map(|(rest, _)| rest)
        .context("single word")?;
    for bad in ["", missing, &extra, &oversized, "<b>not</b> a phrase"] {
        let (status, body) = f.reset("csrfuser", bad, NEW_PASSWORD).await?;
        assert_eq!(status, 400);
        assert!(body.contains("Enter the 12 words of your recovery phrase"));
    }
    // A file attachment is never accepted, and nothing works through a URL.
    let attachment = multipart(
        &[
            ("username", "csrfuser".into()),
            ("recovery_phrase", phrase.clone()),
            ("new_password", NEW_PASSWORD.into()),
            ("confirm_new_password", NEW_PASSWORD.into()),
        ],
        None,
    );
    let headers = format!("{MULTIPART}{origin}");
    let (status, _) = raw(&f, "POST", "/reset-password", None, &attachment, &headers).await?;
    assert_eq!(status, 415);
    assert_eq!(f.count("recovery_phrases").await?, 1);
    assert_eq!(f.login_status("csrfuser", PASSWORD).await?, 303);

    // What a browser sends for a phrase pasted from the file with line breaks.
    let pasted = format!("\u{feff} {}\r\n\r\n", phrase.replace(' ', "\r\n"));
    assert_eq!(f.reset("csrfuser", &pasted, NEW_PASSWORD).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn reset_requires_same_origin_and_ignores_stale_sessions() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let phrase = f.enroll(PASSWORD).await?;
    let fields = encode(&[
        ("username", "csrfuser"),
        ("recovery_phrase", &phrase),
        ("new_password", NEW_PASSWORD),
        ("confirm_new_password", NEW_PASSWORD),
    ]);
    // A live session cookie does not excuse missing or foreign provenance.
    for cookie in [None, Some(f.session.token.as_str())] {
        for provenance in [
            "",
            "Origin: null\r\n",
            "Origin: https://attacker.example\r\n",
            "Sec-Fetch-Site: cross-site\r\n",
        ] {
            let headers = format!("{FORM}{provenance}");
            let (status, _) = raw(
                &f,
                "POST",
                "/reset-password",
                cookie,
                fields.as_bytes(),
                &headers,
            )
            .await?;
            assert_eq!(status, 403, "{provenance}");
        }
    }
    assert_eq!(f.count("recovery_phrases").await?, 1);
    auth::revoke_session(&f.state.pool, &f.session.token).await?;
    let origin = format!("Origin: http://{}\r\n", f.address);
    assert_eq!(f.form("/reset-password", &fields, &origin).await?.0, 303);
    Ok(())
}

#[tokio::test]
async fn phrases_stay_out_of_logs_exports_urls_and_the_database() -> anyhow::Result<()> {
    const CHILD: &str = "RUSTPOST_TEST_RECOVERY_LOGS";
    // Log capture is only reliable process-wide: another test may already have
    // cached an event as unwanted. So this test repeats itself in a process of
    // its own, which also captures the database and hashing threads.
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current()
            .name()
            .context("test thread has no name")?
            .to_owned();
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name])
            .env(CHILD, "1")
            .output()?;
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{report}");
        assert!(report.contains("1 passed"), "{report}");
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let log_path = directory.path().join("server.log");
    let log_file = Arc::new(std::fs::File::create(&log_path)?);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_file)
        .finish();
    tracing::subscriber::set_global_default(subscriber)?;

    let f = Fixture::with_settings(open_settings()).await?;
    let phrase = f.enroll(PASSWORD).await?;
    let verifier: String = f
        .state
        .pool
        .call(|conn| {
            Ok(
                conn.query_row("SELECT verifier FROM recovery_phrases", [], |row| {
                    row.get(0)
                })?,
            )
        })
        .await?;
    assert!(verifier.starts_with("$argon2id$v=19$"));
    let mut archive = Vec::new();
    flate2::read::GzDecoder::new(f.archive().await?.as_slice()).read_to_end(&mut archive)?;
    assert!(contains(&archive, b"csrfuser"));
    for private in [
        phrase.as_str(),
        verifier.as_str(),
        "recovery_phrase",
        "issue_id",
    ] {
        assert!(!contains(&archive, private.as_bytes()));
    }

    assert_eq!(f.reset("missing1", &phrase, NEW_PASSWORD).await?.0, 401);
    let extra = format!("{phrase} zoo");
    assert_eq!(f.reset("csrfuser", &extra, NEW_PASSWORD).await?.0, 400);
    let foreign = "Sec-Fetch-Site: cross-site\r\n";
    let (status, _) = f
        .reset_from("csrfuser", &phrase, NEW_PASSWORD, foreign)
        .await?;
    assert_eq!(status, 403);
    // An internal failure while the phrase is in hand is logged as an error.
    f.sql(
        "CREATE TEMP TRIGGER fail_reset BEFORE UPDATE ON users
         BEGIN SELECT RAISE(ABORT,'injected reset failure'); END;",
    )
    .await?;
    assert_eq!(f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.0, 500);
    f.sql("DROP TRIGGER fail_reset").await?;
    // The failed transaction gave the phrase back.
    let (status, response) = f.reset("csrfuser", &phrase, NEW_PASSWORD).await?;
    assert_eq!(status, 303);
    assert!(!response.contains(&phrase));

    for file in database_files(&f)? {
        assert!(!contains(&file, phrase.as_bytes()));
    }
    let logs = std::fs::read_to_string(log_path)?;
    // The capture works: expected events are present.
    assert!(logs.contains("state-changing request provenance rejected"));
    assert!(logs.contains("injected reset failure"));
    for private in [
        phrase.as_str(),
        &phrase.replace(' ', "+"),
        verifier.as_str(),
    ] {
        assert!(!logs.contains(private));
    }
    Ok(())
}

#[tokio::test]
async fn phrase_and_reset_pages_are_never_cached_and_work_without_scripts() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let (_, setup) = f
        .request("GET", "/settings/recovery-phrase", &[], "")
        .await?;
    let (status, issued) = f.submit_issue(PASSWORD).await?;
    assert_eq!(status, 200);
    let phrase = shown_phrase(&issued)?;
    let form = text(raw(&f, "GET", "/reset-password", None, &[], "").await)?.1;
    let refused = f.reset("csrfuser", WRONG, NEW_PASSWORD).await?.1;
    let malformed = f.reset("csrfuser", "x", NEW_PASSWORD).await?.1;
    let accepted = f.reset("csrfuser", &phrase, NEW_PASSWORD).await?.1;
    for response in [&setup, &issued, &form, &refused, &malformed, &accepted] {
        assert!(response.contains("cache-control: no-store\r\n"));
    }

    for warning in [
        "This is the only time RustPost shows this phrase.",
        "The file is plain text.",
        "There is no email fallback.",
        "Never enter a cryptocurrency wallet seed here.",
        "Download recovery phrase (.txt)",
    ] {
        assert!(issued.contains(warning), "{warning}");
    }
    // The phrase appears once and no link, field or route offers it again.
    assert_eq!(issued.matches(&phrase).count(), 1);
    assert!(!issued.contains("data:text"));
    let download = "/settings/recovery-phrase/download";
    let (status, _) = f.request("GET", download, &[], "").await?;
    assert_eq!(status, 404);

    // The form posts, the text box needs no script, and the picker is unnamed.
    assert!(form.contains(r#"<form method="post" action="/reset-password""#));
    assert!(form.contains("Paste recovery phrase"));
    assert!(form.contains("Choose recovery phrase file (.txt)"));
    assert!(form.contains("Never enter a cryptocurrency wallet seed here."));
    assert!(form.contains(r#"name="recovery_phrase""#));
    let picker = form
        .split_once(r#"<input id="recovery_file""#)
        .and_then(|(_, rest)| rest.split_once('>'))
        .context("missing picker")?
        .0;
    assert!(!picker.contains("name="));
    let (_, login) = f.request("GET", "/login?reset=1", &[], "").await?;
    assert!(login.contains(r#"href="/reset-password""#));
    assert!(login.contains("log in with the new one"));
    Ok(())
}

#[tokio::test]
async fn signup_offers_recovery_without_requiring_it() -> anyhow::Result<()> {
    let f = Fixture::with_settings(open_settings()).await?;
    let (status, page) = f.request("GET", "/onboarding", &[], "").await?;
    assert_eq!(status, 200);
    assert!(page.contains("Recovery phrase (optional)"));
    assert!(page.contains(r#"href="/settings/recovery-phrase""#));
    let body = multipart(
        &[
            ("csrf", f.session.csrf_token.clone()),
            ("intent", "skip".into()),
        ],
        None,
    );
    let (status, response) = f.request("POST", "/onboarding", &body, MULTIPART).await?;
    assert_eq!(status, 303);
    assert!(response.contains("location: /home\r\n"));
    assert_eq!(f.count("recovery_phrases").await?, 0);
    assert_eq!(f.request("GET", "/home", &[], "").await?.0, 200);
    Ok(())
}
