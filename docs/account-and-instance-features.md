# Using RustPost

RustPost is a community website for posts, media, and conversations. Log in to write posts and follow people; use **Settings** to manage your own account. Administrators also see **Admin** for site-wide controls.

[All guides](README.md) · [Install RustPost](getting-started.md) · [Detailed account rules](account-reference.md)

## Write and read posts

Write in the Home Feed's post box. The default limit is 280 characters, and the site owner can change it. You can attach images, videos, or Markdown files before publishing. Open a post to read the conversation and reply.

Use **Following** to read people you follow. Profiles have tabs for posts, replies, media, and liked posts. You can like, repost, quote, or bookmark a post; bookmarks are private. Your profile settings control whether your liked posts are public.

You can edit your own post text for 15 seconds after publishing by default. The site owner can shorten, extend (up to five minutes), or disable that window. Edited posts are marked. You can also pin a post to your profile.

Search finds posts and accounts; notifications collect activity involving you. Core forms work without JavaScript, though enhancements such as mention suggestions require it.

See [community tools](community-tools.md) for drafts, UTC scheduling, per-image descriptions, polls, search filters, history navigation, media processing, and short deletion undo.

### Read a Markdown attachment

Choose **Attach media** and select a `.md` file. The file pickers for posts and drafts list Markdown files alongside images and videos. Markdown formatting applies only to the uploaded file. The text you type in the post keeps its usual formatting.

Choose **Read** to open the document or **Download original** to save its exact bytes. The reader displays headings, lists, tables, quotes and code. On a narrow screen, scroll wide tables and code blocks sideways. The reader shows raw HTML as text, omits images and allows only HTTP and HTTPS links.

The reader accepts up to 128 KiB of UTF-8 text. If the document is larger, empty, invalid or too complex, the reader offers the original download. The same access rules apply to both actions, including for private drafts and recoverable deletions.

### Check files for private details

Readers may receive the original file you attach. Remove details you want to keep private, such as a photo's location, before you upload it.

- The post usually shows your original when you publish. If a converted copy is already available, as it may be for a saved draft or a file uploaded before, the post shows that copy instead. The original stays in use while conversion is waiting, and if conversion is off, unavailable or fails.
- After a successful conversion, the post shows the converted copy. The site owner's `media.keep_original_uploads` setting decides whether the original is deleted or kept. Anyone who can see the post can still open a kept original if they have its link.
- RustPost does not promise that conversion removes descriptive details. It can also keep technical details needed for playback, such as duration and color information.
- **Download video** saves the version the post is showing. For a Markdown attachment, **Download original** saves the exact file you uploaded.

If a file is rejected, the form explains whether to choose another file or try again later. Without JavaScript, select your files again before resubmitting, because browsers do not refill file pickers. This also applies when a draft edit is rejected. The form keeps the descriptions you wrote for new files and shows which file each one belongs to. A description is used again only when you select exactly the same file, in any order. For a different, edited or renamed file, copy the text you want into that file's description.

## Set up your profile

Open **Settings** to change your display name, bio, location, website, picture, banner, and media-blur preferences. A username is your account handle; a display name is the name shown beside your posts.

Use **Theme** in the site header to choose **Light** or **Dark**. This choice is saved only in this browser profile for this RustPost site, even when signed out. **Default** clears the browser choice and uses light mode, or an older account theme if you previously saved one.

To change your username, use the **Username** panel and confirm your current password. Your posts, follows, and account identity stay with you. Previous usernames remain reserved while the account exists, and old profile URLs show history rather than silently becoming another person's profile. See [Username history](account-reference.md#username-changes-and-history-34).

## Choose who you follow and what you see

Visit a profile to follow it. If that account requires approval, your request remains pending until its owner accepts it.

To require approval for your own new followers, enable **Require approval for new followers** in Settings. Review requests on **Follow requests**. Existing followers stay approved. Turning the preference off does not automatically approve outstanding requests; you can still accept or reject them. This controls following; it is not a promise that your posts are private or hidden from public visitors.

| Control | What it does |
| --- | --- |
| Block | Removes follows in both directions and prevents interactions between the accounts. Their posts are hidden from one another's normal views. Unblocking allows interaction again but does not recreate removed follows. |
| Mute | Hides an account's posts from your feeds, search, suggestions, notifications, and profile activity without notifying them. |
| Muted words | Hides matching text in relevant feeds and previews. Matching ignores case and can match inside a word: `cat` also matches `concatenate`. Your own posts remain visible to you. |

These preferences do not erase content from the database. An account being deleted or a post being removed has separate rules.

## Export or import your account

Use the account export/import controls in **Settings**. An export is a `.tar.gz` archive containing your profile information, posts, media, outgoing follows, and muted words. Keep it private: it contains your personal content.

To import, first create or log in to the destination RustPost account, then open its import page and select your archive. Imports add content to that account; they do not create accounts or change the destination username. Non-empty destination profile fields are kept, and the result reports skipped items. Importing the same archive into the same account again is rejected.

Follows can only reconnect to accounts that exist on the destination site. Protected accounts still require approval. Passwords, sessions, administrator access, notifications, likes, bookmarks, and reposts are not transferred. References to other people's posts may not survive a transfer. Drafts, schedules, poll definitions/votes, and deletion recovery are not part of account archive format 1; full-site backups preserve them.

The default compressed archive limit is 300 MiB; the owner can change it. See the [archive format and import rules](account-reference.md#account-export-and-import-29) for the full inclusion list, independent expansion limits, and validation behavior.

An account export is **not a full-site backup**. Administrators should use [Backups](operator-guide.md#backup-and-restore) to preserve the whole community.

## Change your password or delete your account

Change your password in **Settings** using your current password and a new one. An administrator can require you to change it at your next authenticated visit, or sign all of your sessions out. A forced logout does not itself prevent you from logging in again.

If you might forget your password, [set up a recovery phrase](#recover-a-forgotten-password) while you can still log in.

To delete your account, use the deletion flow in Settings and confirm your password. By default, you have **30 days to cancel**. The page shows the deadline; the owner can configure another grace period, including immediate deletion.

While deletion is pending, you can log in, read, export your data, change your password, reset a forgotten password, log out, or cancel deletion. Resetting a password does not cancel the deletion. Publishing and social actions are restricted. After final deletion, the account's content and relationships are removed; shared media still referenced by another account is retained. Old usernames can be registered again, with a notice identifying the new holder as a different account. See [Deletion rules](account-reference.md#account-deletion-grace-period-33).

## Recover a forgotten password

RustPost does not ask for an email address or phone number, so it cannot send you a reset link. Instead, you can create a **recovery phrase**: 12 random words that let you choose a new password. It is optional and off until you turn it on.

> **There is no fallback.** If you lose both your password and your phrase, you cannot recover the account yourself. A phrase cannot be shown again, and one cannot be created without your current password.

### Set up a phrase

1. Open **Settings → Recovery phrase**. New accounts are also offered this after signup and can skip it.
2. Enter your current password and create the phrase. Your password does not change.
3. Save the phrase before you leave the page. It is shown only once.

Write the words down in order, keep them in a password manager, or use **Download recovery phrase (.txt)**. The file is plain text, so anyone who opens it can read the phrase. Keep it somewhere private and do not share it. The download button needs JavaScript; without it, copy the words from the page.

Anyone with your username and phrase can take over your account, so treat the phrase like a password. It is not a cryptocurrency wallet seed. Never enter a wallet seed into RustPost.

### Use it to choose a new password

1. On the login page, choose **Forgot your password?**
2. Enter your username, then paste the phrase or choose the `.txt` file you saved. Your browser reads the file and fills in the text box; the file itself is not uploaded. Without JavaScript, type or paste the words.
3. Enter the new password twice.

You are then signed out everywhere and log in with the new password. The phrase works once, so create a replacement in Settings. You cannot log in with a phrase.

If the reset is refused, the page does not say whether the username or the phrase was wrong. Repeated attempts are limited for 15 minutes.

### Replace it or turn it off

Both are in **Settings → Recovery phrase** and need your current password. The old phrase stops working immediately. Changing your password in Settings leaves the phrase working, and the confirmation reminds you of that. Replace the phrase as well if someone may have seen it, or turn it off if you did not create it.

See the [recovery phrase rules](account-reference.md#recovery-phrases-81) for the details.

## Community announcements and maintenance

Administrators can publish an announcement from **Admin**. It appears near the site name and can be cleared or disabled there.

Maintenance mode pauses registration and ordinary users' publishing while the site remains readable. Logins, likes, bookmarks, follows, settings, exports, and account deletion remain available. Administrators can still publish to verify the site. Maintenance mode is not a shutdown and does not make the database safe to replace: [stop the server before restoring](operator-guide.md#backup-and-restore).

Administrators can find day-to-day controls in the [operator guide](operator-guide.md). Developers and operators needing precise restrictions can read the [account behavior reference](account-reference.md).
