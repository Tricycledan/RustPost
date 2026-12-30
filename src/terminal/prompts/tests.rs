use super::*;

/// Answers each prompt in order and records everything shown to the operator.
fn run(minimum: usize, answers: &[&str]) -> anyhow::Result<(String, Vec<String>)> {
    let mut settings = config::Settings::default();
    settings.accounts.min_password_length = minimum;
    let shown = std::cell::RefCell::new(Vec::new());
    let mut answers = answers.iter();
    let password = read_password(
        &settings,
        |prompt| {
            shown.borrow_mut().push(prompt.to_owned());
            let answer = answers
                .next()
                .ok_or_else(|| anyhow::anyhow!("unexpected prompt: {prompt}"))?;
            Ok(Zeroizing::new((*answer).to_owned()))
        },
        |message| shown.borrow_mut().push(message.to_owned()),
    )?;
    assert!(answers.next().is_none(), "not every answer was requested");
    Ok((password.to_string(), shown.into_inner()))
}

#[test]
fn short_password_is_rejected_before_confirmation() -> anyhow::Result<()> {
    let (password, shown) = run(12, &["elevenchars", "twelve-chars", "twelve-chars"])?;
    assert_eq!(password, "twelve-chars");
    assert_eq!(
        shown,
        [
            "Admin password (at least 12 characters): ",
            "password is too short (at least 12 characters); retry or Esc to cancel.",
            "Admin password (at least 12 characters): ",
            "Confirm admin password: ",
        ]
    );
    Ok(())
}

#[test]
fn mismatched_confirmation_restarts_from_the_password() -> anyhow::Result<()> {
    let (password, shown) = run(3, &["one", "two", "six", "six"])?;
    assert_eq!(password, "six");
    assert_eq!(
        shown,
        [
            "Admin password (at least 3 characters): ",
            "Confirm admin password: ",
            "Passwords do not match; retry or Esc to cancel.",
            "Admin password (at least 3 characters): ",
            "Confirm admin password: ",
        ]
    );
    Ok(())
}

#[test]
fn prompt_omits_a_disabled_minimum() -> anyhow::Result<()> {
    let (password, shown) = run(0, &["", ""])?;
    assert_eq!(password, "");
    assert_eq!(shown, ["Admin password: ", "Confirm admin password: "]);
    Ok(())
}

#[test]
fn admin_name_is_offered_only_to_the_first_administrator() -> anyhow::Result<()> {
    let settings = config::Settings::default();
    for (first_admin, expected, reports) in [
        (true, "admin", &[][..]),
        (
            false,
            "operator",
            &["username is reserved; retry or Esc to cancel."][..],
        ),
    ] {
        let mut answers = ["admin", "operator"].iter();
        let mut reported = Vec::new();
        let username = read_username(
            &settings,
            first_admin,
            |prompt| {
                let answer = answers
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("unexpected prompt: {prompt}"))?;
                Ok(Zeroizing::new((*answer).to_owned()))
            },
            |message| reported.push(message.to_owned()),
        )?;
        assert_eq!(username, expected);
        assert_eq!(reported, reports);
    }
    Ok(())
}
