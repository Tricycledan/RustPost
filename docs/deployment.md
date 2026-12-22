# Make your site public

The [quick start](getting-started.md) runs RustPost for your own computer. To invite other people, run it on a computer or server that stays on and give visitors an address they can reach.

The usual public setup is **browser → HTTPS reverse proxy → RustPost**. A reverse proxy accepts encrypted web traffic and forwards it to the app. RustPost itself serves HTTP.

[All guides](README.md) · [Docker](docker.md) · [Settings](operator-guide.md#configuration) · [Backups](operator-guide.md#backup-and-restore)

## Before inviting people

1. Complete local setup and create the administrator.
2. Decide whether anyone can register. Change `accounts.registration_enabled` if you want signups closed.
3. Configure your domain, HTTPS certificate, and reverse proxy.
4. Keep RustPost's HTTP port accessible only to the proxy. Use firewall rules and suitable listener settings for your deployment.
5. Make a backup and arrange an off-host copy.
6. Verify login, posting, media, and restart persistence through the public address.

Use a dedicated unprivileged OS account and a private data directory. For an unattended process, configure your service manager to start the executable with an absolute `--data-dir` and `--console off`, and to send a graceful stop signal. Allow backup work to finish before forcing termination. There is no bundled service-manager installation or updater daemon.

## HTTPS and proxy settings

For a proxy running directly on the same host, edit the existing settings to include:

```toml
[server]
host = "127.0.0.1"
port = 8080
public_url = "https://social.example.com"
cookie_secure = true
trusted_proxy_cidrs = ["127.0.0.1/32", "::1/128"]
```

Use your own domain and keep the rest of the generated file. Validate the settings and restart RustPost. `public_url` accepts an HTTP(S) URL without credentials or a blank value. It is for terminal display only. Site links remain relative. Configure DNS, TLS, and routing separately.

Preserve the public **Host** header at the proxy. Strip or overwrite client-supplied forwarding headers at the public edge. List only your proxy IPs or CIDRs in `trusted_proxy_cidrs`. RustPost accepts the following headers only when the direct peer is on that list.

- **X-Forwarded-Proto** supplies `http` or `https` for origin checks and the Secure flag on session cookies. Without a trusted scheme, `cookie_secure` selects HTTPS when true and HTTP when false.
- **X-Forwarded-For** supplies a chain of up to 16 IP addresses. RustPost reads from right to left, skipping trusted proxies until it reaches an untrusted address or the start of the chain. Without a trusted chain it uses the direct peer address.

Send each header once. Duplicate or malformed forwarding headers from a trusted proxy can cause request rejection.

Honor RustPost's `Cache-Control` headers on `/uploads/`, including partial responses and errors. Owner-only files and previews use `private, no-store`. A path shared with a public post can still be public. Avoid blanket caching rules for uploads because access can change when a post is deleted or restored.

An incorrect Host or scheme can cause rejected forms or login failures. Authenticated forms also require CSRF tokens. Test login and posting through HTTPS.

### Containers and proxies on other hosts

The Docker image listens on `0.0.0.0` **inside** the container on first boot, but the quick-start port mapping publishes only to the host's `127.0.0.1`. A proxy in a different container or on another host needs an intentionally configured private network path.

Set `trusted_proxy_cidrs` to the actual proxy peer address seen by RustPost. Docker networking may mean that address is not loopback. Keep access to the app port restricted even when its listener is `0.0.0.0`; that setting alone does not secure it. See [Docker storage and settings](docker.md).

## Tor alongside HTTPS

You can add an [onion address](operator-guide.md#tor--arti) while keeping HTTPS available. Keep `tor.display_onion_address` blank. RustPost displays the address supplied by the running Arti service. In dual mode, HTTP keeps serving if Arti startup fails. With `tor.tor_only = true`, startup requires Arti and the public HTTP listener is disabled.

Onion requests ignore both forwarding headers, even on trusted loopback connections. Requests on the Arti listener or with a `.onion` host use HTTP for origin and cookie checks regardless of `cookie_secure`.

Test ordinary HTTPS and onion login separately. Publishing an onion address is not proof of external reachability or an anonymity guarantee.

## Health and logs

Use `GET /health/live` to check that HTTP responds. `GET /health/ready` checks local snapshot access and SQLite availability. Neither endpoint checks worker health, Tor publication, or external reachability. For details use the [terminal console](terminal-console.md), **Admin → Health**, and **Media jobs**. The admin pages require an admin session.

Operational events are retained in a bounded in-memory log and `logs/events.log`. These omit arbitrary request/secret fields and are best-effort diagnostics, not a durable audit journal. Retain the data directory and back up the whole site using the app's backup format rather than copying a live SQLite file alone.

## Security and dependency review

RustPost hashes passwords with Argon2id, uses HttpOnly/SameSite=Lax session cookies, validates authenticated form tokens, escapes rendered user content, and validates uploaded content rather than trusting filenames. SVG is not an allowed default upload type. These controls still depend on correct deployment and maintained dependencies.

Dependency review is separate from successful compilation and tests. The v1.1.0 changelog records open upstream **RUSTSEC-2023-0071** and **RUSTSEC-2026-0387** findings. Do not treat an old advisory list as a fresh audit: inspect the latest [Dependency Audit workflow](https://github.com/csd113/RustPost/actions/workflows/audit.yml) report and run `cargo audit --file Cargo.lock` when evaluating a source build or release. The workflow is report-only; a successful workflow status can still include vulnerability findings.

RustPost v1.2.0 introduced a shared bundled SQLite with the fix for [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459). Restore only trusted full-site archives.

The earlier Arti 0.48.0 audit reported [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071) for `rsa` 0.9.10, which Arti 0.48.0 uses through `tor-llcrypto` and its key crates. That Arti version did not accept the patched RSA 0.10 release. That lockfile also reported [RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387) for `crypto-bigint` 0.5.5 through an optional dependency of Arti’s SSH key crate. That package was not in the compiled production dependency graph with RustPost’s enabled features. RustPost 1.3.0 upgrades Arti; recheck both advisories and maintenance warnings against its current lockfile and audit report before deployment.

For historical context, v1.0.0 recorded the transitive `rsa 0.9.10` / RUSTSEC-2023-0071 exception and maintenance warnings for `bincode 2.0.1` and `paste 1.0.15`. Those notes are evidence about that release, not a claim that the current dependency graph is clean or identical. Keep the [changelog](../CHANGELOG.md) and the current audit report with your deployment review.

## Practical limits

RustPost serves one independent community and does not federate. Search uses SQLite FTS5 with basic user matching and fixed result limits. Reporting and moderation workflows are limited, and broader accessibility review is still outstanding. Media conversion runs during uploads, so large files and slow hardware can delay requests.

After updates or configuration changes, recheck your public login, posting, media, backup, and restart flows. See [Software updates](software-updates.md) for manual installation and rollback considerations.
