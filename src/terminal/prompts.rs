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
    loop {
        let password = input.line("Admin password: ", true)?;
        let confirm = input.line("Confirm admin password: ", true)?;
        if *password != *confirm {
            stderr_raw(format_args!(
                "Passwords do not match; retry or Esc to cancel.\r\n"
            ));
            continue;
        }
        match crate::validation::validate_password(&password, settings) {
            Ok(()) => return Ok(password),
            Err(error) => stderr_raw(format_args!(
                "{}; retry or Esc to cancel.\r\n",
                terminal::display_text(&error.to_string())
            )),
        }
    }
}

pub fn prompt_credentials(
    settings: &config::Settings,
    shutdown: watch::Receiver<bool>,
    with_display: bool,
) -> anyhow::Result<FirstAdminCredentials> {
    let input = terminal::input::Input::open(shutdown)?;
    let username = loop {
        let username = input.line("Admin username: ", false)?;
        match crate::validation::normalize_username(&username, settings.accounts.max_username_len) {
            Ok(username) => break username,
            Err(error) => stderr_raw(format_args!(
                "{}; retry or Esc to cancel.\r\n",
                terminal::display_text(&error.to_string())
            )),
        }
    };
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
