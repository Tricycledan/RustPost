//! Administrator prompts shared by first boot and CLI account commands.

use tokio::sync::watch;
use zeroize::Zeroizing;

use super::stderr_raw;
use crate::{config, terminal};

pub struct FirstAdminCredentials {
    pub username: String,
    pub display_name: Option<String>,
    pub password: Zeroizing<String>,
}

pub fn prompt_password(
    input: &terminal::input::Input,
    settings: &config::Settings,
) -> anyhow::Result<Zeroizing<String>> {
    read_password(
        settings,
        |prompt| input.line(prompt, true),
        |message| stderr_raw(format_args!("{message}\r\n")),
    )
}

/// Confirms only a password that already meets the configured rules.
fn read_password(
    settings: &config::Settings,
    mut read: impl FnMut(&str) -> anyhow::Result<Zeroizing<String>>,
    mut report: impl FnMut(&str),
) -> anyhow::Result<Zeroizing<String>> {
    let requirement = match settings.accounts.min_password_length {
        0 => String::new(),
        1 => " (at least 1 character)".to_owned(),
        minimum => format!(" (at least {minimum} characters)"),
    };
    let prompt = format!("Admin password{requirement}: ");
    loop {
        let password = read(&prompt)?;
        if let Err(error) = crate::validation::validate_password(&password, settings) {
            report(&format!(
                "{}{requirement}; retry or Esc to cancel.",
                terminal::display_text(&error.to_string())
            ));
            continue;
        }
        let confirm = read("Confirm admin password: ")?;
        if *password == *confirm {
            return Ok(password);
        }
        report("Passwords do not match; retry or Esc to cancel.");
    }
}

fn read_username(
    settings: &config::Settings,
    first_admin: bool,
    mut read: impl FnMut(&str) -> anyhow::Result<Zeroizing<String>>,
    mut report: impl FnMut(&str),
) -> anyhow::Result<String> {
    let normalize = if first_admin {
        crate::validation::normalize_admin_username
    } else {
        crate::validation::normalize_username
    };
    loop {
        let username = read("Admin username: ")?;
        match normalize(&username, settings.accounts.max_username_len) {
            Ok(username) => return Ok(username),
            Err(error) => report(&format!(
                "{}; retry or Esc to cancel.",
                terminal::display_text(&error.to_string())
            )),
        }
    }
}

pub fn prompt_credentials(
    settings: &config::Settings,
    shutdown: watch::Receiver<bool>,
    with_display: bool,
    first_admin: bool,
) -> anyhow::Result<FirstAdminCredentials> {
    let input = terminal::input::Input::open(shutdown)?;
    let username = read_username(
        settings,
        first_admin,
        |prompt| input.line(prompt, false),
        |message| stderr_raw(format_args!("{message}\r\n")),
    )?;
    let display = if with_display {
        input.line("Admin display name (optional): ", false)?
    } else {
        Zeroizing::new(String::new())
    };
    let display = display.trim();
    if !display.is_empty() {
        crate::validation::validate_profile_text(display, "", settings)?;
    }
    let password = prompt_password(&input, settings)?;
    Ok(FirstAdminCredentials {
        username,
        display_name: (!display.is_empty()).then(|| display.to_owned()),
        password,
    })
}

#[cfg(test)]
mod tests;
