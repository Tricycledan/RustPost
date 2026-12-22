//! Recovery phrase setup, one-time display and the password reset form.

use html_escape::{encode_double_quoted_attribute as attr, encode_text as text};

use super::forms::password_requirement_hint;
use super::{notice, password_length_attrs};
use crate::recovery::{Enrollment, Phrase, word_list};

const WALLET_WARNING: &str = "Never enter a cryptocurrency wallet seed here. RustPost phrases have nothing to do with wallets, and this site will never ask for a wallet seed.";

/// Shown after a password change, which leaves the phrase valid. Someone who
/// knew the old password could have created a phrase the owner never saw.
pub const RECOVERY_STILL_ON: &str = r#"<section class="notice info" role="status" data-testid="recovery-still-on"><p>Your recovery phrase still works. Replace it if someone else may have seen it, or turn it off if you didn't create it.</p><p><a href="/settings/recovery-phrase">Replace or turn off your recovery phrase</a></p></section>"#;

/// Not `required`, because accounts may have an empty password while the
/// configured minimum length is zero. The server always checks the password.
fn current_password_field(id: &str) -> String {
    format!(
        r#"<label for="{id}">Current password</label><div class="password-control"><input id="{id}" name="current_password" type="password" autocomplete="current-password"><button type="button" class="password-toggle" data-password-toggle="{id}" aria-label="Show password">Show</button></div>"#
    )
}

/// Summary panel on the settings page.
pub fn recovery_settings_panel(enrollment: Option<&Enrollment>, confirmation: &str) -> String {
    let (status, action) = enrollment.map_or_else(
        || {
            (
                "Recovery is off for this account.".to_owned(),
                "Set up a recovery phrase",
            )
        },
        |enrollment| {
            (
                format!(
                    "Recovery is on. Your phrase was created {} UTC.",
                    text(&enrollment.created_at)
                ),
                "Replace or turn off your recovery phrase",
            )
        },
    );
    format!(
        r#"<section class="panel settings-card" id="recovery-phrase" data-testid="settings-card"><h2>Recovery phrase</h2>{confirmation}<p class="settings-section-help">Optional. A 12-word phrase lets you choose a new password if you forget yours.</p><p data-testid="recovery-status">{status}</p><p class="actions"><a class="button-link" href="/settings/recovery-phrase">{action}</a></p></section>"#
    )
}

/// Where a signed-in user enables, replaces or turns off the phrase.
pub fn recovery_setup_page(
    enrollment: Option<&Enrollment>,
    csrf: &str,
    error: Option<&str>,
) -> String {
    let notice = error.map_or_else(String::new, |message| notice("error", message));
    let csrf = attr(csrf);
    let password = current_password_field("recovery_password");
    let issue_form = |issue_id: &str, button: &str| {
        format!(
            r#"<form method="post" action="/settings/recovery-phrase" class="settings-password-form"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="replaces" value="{}">{password}<div class="settings-form-actions"><button class="primary" type="submit">{button}</button></div></form>"#,
            attr(issue_id)
        )
    };
    let controls = enrollment.map_or_else(
        || {
            format!(
                "<h2>Create a phrase</h2><p>Your password stays the same.</p>{}",
                issue_form("", "Create recovery phrase")
            )
        },
        |enrollment| {
            format!(
                r#"<p data-testid="recovery-status">Recovery is on. Your phrase was created {} UTC.</p><h2>Replace your phrase</h2><p>The phrase you have now stops working as soon as the new one is created.</p>{}<h2>Turn off recovery</h2><p>Your phrase stops working. You can create another at any time.</p><form method="post" action="/settings/recovery-phrase/disable" class="settings-password-form"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="issue_id" value="{}">{}<div class="settings-form-actions"><button class="danger" type="submit">Turn off recovery</button></div></form>"#,
                text(&enrollment.created_at),
                issue_form(&enrollment.issue_id, "Create replacement phrase"),
                attr(&enrollment.issue_id),
                current_password_field("disable_recovery_password"),
            )
        },
    );
    format!(
        r#"{notice}<section class="panel settings-card recovery-panel" data-testid="recovery-setup"><h1>Recovery phrase</h1><p>A recovery phrase is 12 random words that let you choose a new password if you forget yours. It is optional, it works once, and you can't log in with it.</p><p><strong>There is no email fallback.</strong> If you lose both your password and your phrase, you can't recover this account yourself.</p><p>Anyone who has the phrase and knows your username can take over your account. Keep it as private as your password.</p><p>{WALLET_WARNING}</p>{controls}<p class="actions"><a class="button-link" href="/settings">Back to settings</a></p></section>"#
    )
}

/// The only page that ever contains an issued phrase.
pub fn recovery_phrase_page(phrase: &Phrase, replaced: bool) -> String {
    let replaced = if replaced {
        "<p>Your previous phrase no longer works.</p>"
    } else {
        ""
    };
    format!(
        r#"<section class="panel settings-card recovery-panel" data-testid="recovery-issued"><h1>Save your recovery phrase</h1><p><strong>This is the only time RustPost shows this phrase.</strong> Save it before you leave the page.</p>{replaced}<p id="recovery-phrase" class="recovery-phrase notranslate" translate="no" data-testid="recovery-phrase">{}</p><p data-recovery-download hidden><button class="primary" type="button">Download recovery phrase (.txt)</button></p><noscript><p>The download button needs JavaScript. Copy the words or write them down in order instead.</p></noscript><ul><li>The file is plain text. Anyone who opens it can read the phrase, so save it somewhere private and don't share it.</li><li>A password manager, or paper kept somewhere safe, also works. Keep the words in this order.</li><li>There is no email fallback. If you lose both your password and this phrase, you can't recover this account yourself.</li><li>The phrase works once. After a reset, log in and create a new one in Settings.</li><li>{WALLET_WARNING}</li></ul><p class="actions"><a class="button-link" href="/settings#recovery-phrase">I saved my phrase</a></p></section>"#,
        text(phrase.as_str())
    )
}

/// The signed-out reset form. A submitted phrase is never written back into the
/// page. The file picker has no name, so its contents can only reach the
/// server through the text box.
pub fn password_reset_form(
    username: &str,
    error: Option<&str>,
    min_password_length: usize,
) -> String {
    let notice = error.map_or_else(String::new, |message| notice("error", message));
    let hint = password_requirement_hint(min_password_length);
    let password = |id: &str, label: &str, show: &str| {
        format!(
            r#"<label for="{id}">{label}</label><p class="field-help" id="{id}-requirement">{hint}</p><div class="password-control"><input id="{id}" name="{id}" type="password" autocomplete="new-password"{}><button type="button" class="password-toggle" data-password-toggle="{id}" aria-label="{show}">Show</button></div>"#,
            password_length_attrs(min_password_length, &format!("{id}-requirement"))
        )
    };
    format!(
        r#"<section class="panel form-card auth-panel" data-testid="form-card"><h1>Reset your password</h1><p>Use the 12-word recovery phrase you saved from Settings. If you never set one up, or have lost it, this form can't help, and there is no email fallback.</p>{notice}<form method="post" action="/reset-password" class="auth-form"><label for="username">Username</label><input id="username" name="username" autocomplete="username" autocapitalize="none" spellcheck="false" value="{username}" required><label for="recovery_phrase">Paste recovery phrase</label><p class="field-help" id="recovery-phrase-help">{WALLET_WARNING}</p><textarea id="recovery_phrase" name="recovery_phrase" class="notranslate" rows="3" autocomplete="off" autocapitalize="none" autocorrect="off" spellcheck="false" translate="no" required aria-describedby="recovery-phrase-help"></textarea><div data-recovery-file hidden><label for="recovery_file">Choose recovery phrase file (.txt)</label><p class="field-help" id="recovery-file-help">Your browser reads the file on this device and fills in the box above. The file is not uploaded.</p><input id="recovery_file" type="file" accept=".txt,text/plain" aria-describedby="recovery-file-help"><p class="field-help" role="status" data-recovery-file-status></p><template>{words}</template></div><noscript><p class="field-help">To use a saved file without JavaScript, open it and copy the words into the box.</p></noscript>{new_password}{confirm_password}<button class="auth-submit" type="submit">Reset password</button></form><p><a href="/login">Back to log in</a></p></section>"#,
        username = attr(username),
        words = word_list(),
        new_password = password("new_password", "New password", "Show new password"),
        confirm_password = password(
            "confirm_new_password",
            "Confirm new password",
            "Show new password confirmation"
        ),
    )
}
