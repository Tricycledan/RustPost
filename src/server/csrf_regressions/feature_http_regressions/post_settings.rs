//! Post switches must agree across the running router, cards and final writes.

use super::*;
use social::{PostAction, PostActions};

const ENHANCED: &str = "X-RustPost-Enhance: 1\r\n";

async fn target(f: &Fixture) -> anyhow::Result<(i64, i64)> {
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let owner = auth::register_user(pool, settings, "owner", PASSWORD, false).await?;
    let id = social::create_post(pool, settings, Some(owner), "example", None, &[]).await?;
    Ok((owner, id))
}

async fn counts(f: &Fixture) -> anyhow::Result<Vec<i64>> {
    let mut counts = Vec::new();
    for table in [
        "posts",
        "post_requests",
        "drafts",
        "likes",
        "bookmarks",
        "reposts",
        "notifications",
        "rate_limit_events",
        "media",
        "media_work",
    ] {
        counts.push(f.count(table).await?);
    }
    Ok(counts)
}

fn assert_disabled((status, response): &(u16, String), headers: &str) -> anyhow::Result<()> {
    assert_eq!(*status, 403, "{response}");
    assert!(response.contains("disabled on this instance"));
    assert!(response.contains("cache-control: no-store"));
    if headers == ENHANCED {
        let (_, body) = response.split_once("\r\n\r\n").context("HTTP body")?;
        let error: serde_json::Value = serde_json::from_str(body)?;
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|m| m.contains("disabled"))
        );
    } else {
        assert!(response.contains("text/html"));
    }
    Ok(())
}

async fn check_denials(f: &Fixture, id: i64) -> anyhow::Result<()> {
    let settings = &f.state.settings;
    let actions = settings.posts.actions();
    let pool = &f.state.pool;
    let path = format!("/posts/{id}");
    let csrf = format!("csrf={}", f.session.csrf_token);
    let quote = format!("{csrf}&text=quote+%40owner");
    let before = counts(f).await?;
    for (action, suffix) in [
        (PostAction::Like, "like"),
        (PostAction::Bookmark, "bookmark"),
        (PostAction::Repost, "repost"),
        (PostAction::Quote, "quote"),
        (PostAction::Reply, "reply"),
    ] {
        if actions.allows(action) {
            continue;
        }
        let route = format!("{path}/{suffix}");
        for headers in ["", ENHANCED] {
            let body = if action == PostAction::Quote {
                &quote
            } else {
                &csrf
            };
            assert_disabled(&f.form(&route, body, headers).await?, headers)?;
            if action == PostAction::Reply {
                for intent in ["publish", "draft", "schedule"] {
                    let fields = [
                        ("csrf", f.session.csrf_token.clone()),
                        ("parent_post_id", id.to_string()),
                        ("intent", intent.into()),
                        ("text", "reply @owner".into()),
                    ];
                    let form = multipart(&fields, None);
                    assert_disabled(
                        &f.request("POST", "/posts", &form, &format!("{MULTIPART}{headers}"))
                            .await?,
                        headers,
                    )?;
                }
            }
        }
        let error = match action {
            PostAction::Like => actions.like(pool, f.user_id, id).await.err(),
            PostAction::Bookmark => actions.bookmark(pool, f.user_id, id).await.err(),
            PostAction::Repost => actions.repost(pool, f.user_id, id).await.err(),
            PostAction::Quote => {
                assert_disabled(&f.request("GET", &route, &[], "").await?, "")?;
                social::create_quote_post(pool, settings, f.user_id, id, "quote")
                    .await
                    .err()
            }
            PostAction::Reply => {
                social::create_post(pool, settings, Some(f.user_id), "reply", Some(id), &[])
                    .await
                    .err()
            }
        };
        assert!(
            error.is_some_and(|err| err.is::<social::DisabledAction>()),
            "{action:?}"
        );
    }
    assert_eq!(counts(f).await?, before);
    Ok(())
}

#[tokio::test]
async fn post_actions_follow_the_saved_switches_after_restart() -> anyhow::Result<()> {
    let mut f = Fixture::new(30, 10).await?;
    let (owner, id) = target(&f).await?;
    social::pin_post(&f.state.pool, owner, id).await?;
    let thread = format!("/posts/{id}");
    assert_eq!(f.state.settings.posts.actions(), PostActions::ALL);
    for (likes, bookmarks, reposts, replies) in [
        (false, true, true, true),
        (true, false, true, true),
        (true, true, false, true),
        (true, true, true, false),
        (false, true, false, true),
        (false, false, false, false),
    ] {
        let mut settings = f.state.settings.clone();
        settings.posts.allow_likes = likes;
        settings.posts.allow_bookmarks = bookmarks;
        settings.posts.allow_reposts = reposts;
        settings.posts.allow_replies = replies;
        admin::write_deep_settings(&f.state.paths.settings_path, &settings)?;
        assert_ne!(f.state.settings.posts.actions(), settings.posts.actions());
        f.restart().await?;
        assert_eq!(f.state.settings.posts.actions(), settings.posts.actions());
        for path in [
            thread.as_str(),
            "/home",
            "/users/owner",
            "/search?q=example",
        ] {
            let (status, page) = f.request("GET", path, &[], "").await?;
            assert_eq!(status, 200, "{path}");
            assert!(page.contains("example"), "{path}");
            for (enabled, control) in [
                (likes, format!(r#"action="{thread}/like""#)),
                (bookmarks, format!(r#"action="{thread}/bookmark""#)),
                (reposts, format!(r#"action="{thread}/repost""#)),
                (reposts, format!(r#"href="{thread}/quote""#)),
                (replies, format!(r#"href="{thread}#reply""#)),
            ] {
                assert_eq!(page.contains(&control), enabled, "{path} {control}");
            }
            if path == thread {
                assert_eq!(page.contains(r#"name="parent_post_id""#), replies);
            }
        }
        check_denials(&f, id).await?;
    }
    Ok(())
}

#[tokio::test]
async fn existing_actions_remain_readable_and_removable_without_charges() -> anyhow::Result<()> {
    let mut f = Fixture::new(30, 10).await?;
    let (_, id) = target(&f).await?;
    let path = format!("/posts/{id}");
    let csrf = format!("csrf={}", f.session.csrf_token);
    let toggles = [
        ("like", "liked", "Unlike"),
        ("bookmark", "bookmarked", "Unbookmark"),
        ("repost", "reposted", "Unrepost"),
    ];
    for (action, _, _) in toggles {
        assert_eq!(f.form(&format!("{path}/{action}"), &csrf, "").await?.0, 303);
    }
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let quote = social::create_quote_post(pool, settings, f.user_id, id, "existing quote").await?;
    social::create_post(
        pool,
        settings,
        Some(f.user_id),
        "existing reply",
        Some(id),
        &[],
    )
    .await?;
    let mut off = settings.clone();
    off.posts.allow_likes = false;
    off.posts.allow_bookmarks = false;
    off.posts.allow_reposts = false;
    off.posts.allow_replies = false;
    off.moderation.reposts_per_minute = 1;
    admin::write_deep_settings(&f.state.paths.settings_path, &off)?;
    let charges = f.count("rate_limit_events").await?;
    let notices = f.count("notifications").await?;
    f.restart().await?;
    for page in [path.as_str(), "/bookmarks"] {
        let (_, html) = f.request("GET", page, &[], "").await?;
        for (action, _, label) in toggles {
            assert!(html.contains(&format!(r#"data-action-kind="{action}" data-remove-only"#)));
            assert!(html.contains(&format!(r#"aria-label="{label}""#)));
        }
        assert!(!html.contains("data-repost-menu-button"));
        assert!(!html.contains(&format!("{path}/quote")));
    }
    let (_, html) = f.request("GET", &path, &[], "").await?;
    assert!(html.contains("existing reply"));
    let (_, html) = f
        .request("GET", &format!("/posts/{}", quote.post_id), &[], "")
        .await?;
    assert!(html.contains("existing quote"));
    assert!(html.contains("example"));
    for (action, flag, _) in toggles {
        let route = format!("{path}/{action}");
        let headers = if action == "like" { "" } else { ENHANCED };
        let (status, body) = f.form(&route, &csrf, headers).await?;
        if headers.is_empty() {
            assert_eq!(status, 303);
        } else {
            assert_eq!(status, 200);
            assert!(body.contains(&format!(r#""{flag}":false"#)));
        }
        assert_disabled(&f.form(&route, &csrf, headers).await?, headers)?;
        assert_eq!(
            f.count(match action {
                "like" => "likes",
                "bookmark" => "bookmarks",
                _ => "reposts",
            })
            .await?,
            0
        );
    }
    assert_eq!(f.count("rate_limit_events").await?, charges);
    assert_eq!(f.count("notifications").await?, notices);
    Ok(())
}

#[tokio::test]
async fn disabled_scheduled_reply_stays_private_and_can_be_cancelled() -> anyhow::Result<()> {
    use social::drafts::{self, DraftInput};

    let mut f = Fixture::new(30, 10).await?;
    let (_, id) = target(&f).await?;
    let input = DraftInput {
        text: "private reply @owner".into(),
        parent_post_id: Some(id),
        scheduled_at: Some(chrono::Utc::now().timestamp()),
        ..DraftInput::default()
    };
    let draft = drafts::save(&f.state.pool, &f.state.settings, f.user_id, input.clone()).await?;
    let mut off = f.state.settings.clone();
    off.posts.allow_replies = false;
    admin::write_deep_settings(&f.state.paths.settings_path, &off)?;
    f.restart().await?;
    let pool = &f.state.pool;
    let settings = &f.state.settings;
    let before = counts(&f).await?;
    let path = format!("/drafts/{draft}");
    let (status, page) = f.request("GET", &path, &[], "").await?;
    assert_eq!(status, 200);
    assert!(page.contains("private reply"));
    assert!(page.contains("Replies are disabled"));
    assert!(page.contains(&format!("{path}/cancel")));
    assert!(page.contains(&format!("{path}/delete")));
    assert!(!page.contains("Publish now"));
    let revision = drafts::list(pool, f.user_id).await?[0].revision;
    let fields = [
        ("csrf", f.session.csrf_token.clone()),
        ("revision", revision.to_string()),
        ("text", "try to omit parent".into()),
        ("intent", "publish".into()),
    ];
    assert_disabled(
        &f.request("POST", &path, &multipart(&fields, None), MULTIPART)
            .await?,
        "",
    )?;
    assert!(
        drafts::save(pool, settings, f.user_id, input)
            .await
            .is_err()
    );
    let update = DraftInput {
        id: Some(draft),
        revision: Some(revision),
        text: "try to omit parent".into(),
        ..DraftInput::default()
    };
    assert!(
        drafts::save(pool, settings, f.user_id, update)
            .await
            .is_err()
    );
    drafts::publish_due(pool, settings).await?;
    let saved = drafts::list(pool, f.user_id).await?.remove(0);
    assert_eq!(saved.parent_post_id, Some(id));
    assert_eq!(saved.text, "private reply @owner");
    assert_eq!(saved.status, "failed");
    assert!(saved.error.contains("Replies are disabled"));
    assert_eq!(counts(&f).await?, before);
    let form = format!("csrf={}&revision={}", f.session.csrf_token, saved.revision);
    assert_eq!(f.form(&format!("{path}/cancel"), &form, "").await?.0, 303);
    let saved = drafts::list(pool, f.user_id).await?.remove(0);
    assert_eq!(saved.status, "draft");
    assert_eq!(saved.scheduled_at, None);
    Ok(())
}

#[tokio::test]
async fn disabled_replies_admit_only_root_uploads_in_any_field_order() -> anyhow::Result<()> {
    let mut settings = Settings::default();
    settings.posts.allow_replies = false;
    settings.accounts.anonymous_mode_enabled = true;
    let f = Fixture::with_settings(settings).await?;
    let (_, id) = target(&f).await?;
    let before = counts(&f).await?;
    let files = f.files()?;
    let (_, page) = raw(&f, "GET", &format!("/posts/{id}"), None, &[], "").await?;
    assert!(!String::from_utf8(page)?.contains("parent_post_id"));
    let image = png()?;
    let parent = id.to_string();
    let (body, headers) = super::super::multipart(&[
        ("csrf", None, f.session.csrf_token.as_bytes()),
        ("media", Some("early.png"), &image),
        ("text", None, b"reply"),
        ("parent_post_id", None, parent.as_bytes()),
    ]);
    assert_disabled(&f.request("POST", "/posts", &body, headers).await?, "")?;
    let origin = format!("{headers}Origin: http://{}\r\n", f.address);
    assert_eq!(
        raw(&f, "POST", "/posts", None, &body, &origin).await?.0,
        403
    );
    assert_eq!(counts(&f).await?, before);
    assert_eq!(f.files()?, files);
    let fields = [
        ("csrf", f.session.csrf_token.clone()),
        ("text", "root".into()),
    ];
    let (status, response) = f
        .request(
            "POST",
            "/posts",
            &multipart(&fields, Some(&image)),
            &format!("{MULTIPART}{ENHANCED}"),
        )
        .await?;
    assert_eq!(status, 200, "{response}");
    assert!(response.contains("post-created"));
    assert!(!response.contains("#reply"));
    assert_eq!(f.count("media").await?, 1);
    assert_eq!(f.count("posts").await?, 2);
    Ok(())
}
