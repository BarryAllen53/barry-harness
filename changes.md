# Barry Harness 1.0.0 — Context and remote access changes

## Tool output compression

Open **Settings > Context > Tool output compression**. Changes take effect on the next run. Output is compressed after a command has finished, on the text Barry already captured. Compression never runs a command again, never changes its exit code or success state, and never replaces a failure with a summary.

Supported output is handled by the open-source command filters of RTK, compiled into Barry. They cover Git, Cargo and Rust tools, npm, pnpm, yarn, bun, Deno, TypeScript, ESLint, Jest, Vitest and other JavaScript tools, Python tools including pytest, ruff and mypy, Go, Java, Gradle, Maven, .NET, CMake, Make, Ruby, PHP, Flutter, Dart, Swift, Zig, Docker and Compose, kubectl, GitHub CLI, Terraform, common search tools such as rg and grep, file listings and repetitive logs. A command is only recognised from its own words, never by splitting a complex PowerShell or shell script: pipelines, redirects and variable assignments keep their normal output. Unrecognised programs use the generic fallback when it saves at least a tenth of a long output, and short outputs pass through unchanged.

Compression always keeps test names, assertion failures, compiler errors and warnings with their locations and codes, repository state and changed lines, package conflicts, security warnings and missing-result counts. Omitted text remains recoverable through `context_recall`, and a tool result that is already compressed is not compressed again.

Choose a profile to set the defaults:

- **Disabled** turns optional compression off and keeps the existing limits.
- **Conservative** removes only obvious noise, needs a 30 percent reduction and keeps larger previews.
- **Balanced** removes repeated progress and needs a 20 percent reduction.
- **Aggressive** is the default. It uses every verified native filter and keeps a tenth of the original size as the minimum saving.
- **Maximum** also accepts a 5 percent saving and keeps smaller failure previews.
- **Custom** keeps the individual switches exactly as chosen. Changing any switch below selects it automatically.

Individual switches turn command detection, native filters, the generic fallback, recovery and savings tracking on or off, and choose which categories may be compressed: Git, build, tests, compiler diagnostics, package managers, search results, directory listings, infrastructure, repetitive logs, MCP text and web text. Command exit codes, original output preservation and duplicate compression prevention are always enforced and have no switch. Compression runs locally; there are no external services, telemetry, shell hooks or downloads.

The local index is private to each run and rebuilt from the history available to that run. Starting a new context clears it. It holds up to 16 MiB of source text with a separate limit on tree nodes. If indexing is unavailable, the new filters leave the result alone. Existing tool output limits and history cleanup still apply. The index covers text received from tools, which may already be shortened. It excludes images, private reasoning and recall results.

The model can use `context_recall` to list sources, search by words, describe a node, expand original text in pages, compress an eligible range or inspect statistics. Source IDs are local to the run. Statistics compare indexed tool text with its filtered previews in bytes, before general history cleanup, and report command counts by category, fallback use, filter failures, recoveries and filter latency. Token figures are estimates from bytes, not exact counts. Provider usage and billing can differ.

## Context management

The rest of Settings > Context keeps the earlier controls.

- **Index tool results locally and send previews** limits long text to a beginning and end with a retrieval ID. The preview defaults to 12,288 bytes and accepts 2,048 to 131,072 bytes.
- **Search and expand earlier conversation summaries** lets the model browse groups of four sources and expand conversation checkpoints. The tree uses short excerpts and the existing compaction summaries. It adds no separate model calls.
- **Allow the model to summarize selected older tool results** enables a shorter, reversible summary for a range of source IDs. It requires indexing. User messages stay intact.
- **Batch older history cleanup to preserve prompt cache prefixes** processes four eligible turns together. Turn it off to clean up as each turn becomes eligible. Two recent turns are protected by default, adjustable from 1 to 32. The automatic compaction threshold and recent token allowance still apply independently.

## Connecting to a server

Choose **Settings > Remote > Connection method**. Enter the server hostname or address and select **Apply server connection** before enabling Remote. Use a fully qualified domain name, a numeric IPv4 address or an IPv6 address. Use ASCII Punycode for internationalized domains. Enter ports in the separate port field. Barry formats IPv6 URLs with brackets.

- **Server — direct HTTPS** listens on IPv4 and IPv6. Point an A or AAAA record to the server or connect by IP. Use port 443 for a standard HTTPS URL, or use an available port from 1024 through 65535. The selected address is included in the server certificate and pairing links. Install the Barry root on each client. Apply firewall rules for both address families. Prefer a private VPN address or an allowlist over unrestricted access.
- **Server — reverse proxy or HTTPS tunnel** keeps Barry on IPv4 loopback. Configure a proxy or tunnel agent on the same server. Use a dedicated public hostname on HTTPS port 443, forward the entire site to the upstream URL shown in Barry, trust the exported Barry root for the upstream, and disable response buffering for streaming. Use a publicly trusted certificate on the proxy. Pairing links use the public hostname. Barry sees the proxy as the connecting client, so sign-in limits are shared across its users.
- **Server — SSH port forwarding** also keeps Barry on IPv4 loopback. Configure SSH access to the server separately. Run the displayed command on the client, adding your SSH login with the -l option if needed. Keep the connection open and use the displayed HTTPS loopback URL on that client. The client must trust the Barry root. For IPv6, the SSH connection can use the server's IPv6 address while the forwarded connection stays on local loopback.

Barry does not change DNS, firewall rules or router settings, start an SSH server, or provision external tunnels. Confirm that the selected address belongs to you before creating pairing links. Changing modes or addresses may rotate the certificate. Export the current root after applying the final settings.

## Using Barry on a phone or tablet

- **Sessions** opens search, conversation history and deleted sessions. Select a conversation to return to chat. **+ New** starts another conversation.
- **Controls** opens project, model, permissions, workspace and automation controls. Select **Chat** to return to your draft.
- **Menu** opens projects, skills, plugins, MCPs, settings and appearance options. In Settings, choose the section from the dropdown.
- Barry tells the agent whether each new request came from the desktop application or a remote browser. This also applies to steering and side questions. No browser fingerprint, IP address or user agent is included in this context.

## Dictating from Chrome

Install the speech model under **Settings > Dictation** on the host. Connect over HTTPS, tap the microphone beside the message box and allow microphone access for the site. Recording uses the browser device. Select **Stop dictation** to send the recording to the Barry computer for transcription. Review the draft and press **Send** when ready.

The host uses the selected local speech model. Barry removes the temporary audio file after processing. If recording is blocked, check Chrome's microphone permission and the operating system's microphone settings. Some devices require a trusted HTTPS certificate.

## Connecting after the update

1. Open **Settings > Remote** on the desktop. Set a user name and password, choose who can connect, then turn on remote access.
2. Use the displayed **HTTPS** address. Replace old HTTP bookmarks. For a phone, select **This network (own devices)** and choose an address reachable from that device. A loopback address only works on the computer running Barry.
3. In the desktop app, open **Settings > Remote > HTTPS trust**. Select **Trust on this PC**, compare the root SHA-256 fingerprint with the desktop, and confirm the certificate dialogs. This adds the public root to Trusted Root Certification Authorities for your Windows account. Other applications using that store can also trust it. Restart Chrome if needed.
4. On another device, select **Export public certificate** on the desktop. Transfer the resulting .crt file using a trusted channel. Verify the file's SHA-256 fingerprint against **Root SHA-256** on the desktop before installing it. Never transfer the private file `remote-https.json`.
5. On Android, look for **Install a certificate > CA certificate** in security settings. On iOS, install the certificate profile, then enable full trust under **Settings > General > About > Certificate Trust Settings**. Managed devices may restrict user certificates.
6. Open the exact HTTPS address shown, then sign in or scan a new one-time pairing code. Do not enter credentials if the browser still reports an unverified connection. The server fingerprint and root fingerprint identify different certificates.

## Certificate lifecycle

Barry creates a local root and a separate server certificate when Remote starts. The signing key for the root is discarded immediately after signing. The server key stays in Barry's settings folder. Existing self-signed server identities are replaced on the first start after this update.

The server certificate is valid for 365 days. Barry checks for replacement at startup and when rebinding. If network addresses change, turn Remote off and on to refresh them. A new address list or certificate renewal creates a new root. Verify the new fingerprint and repeat setup on each device.

Use **Remove Windows trust** with Remote running to remove the current root. Turning off Remote does not remove trust. For older certificates, open `certmgr.msc` and locate the matching Barry Harness Remote entry under Trusted Root Certification Authorities. Verify the certificate before removing it. Remove imported certificates separately on other devices.

## Sign-in and pairing

- A regular sign-in uses a browser session cookie and expires on the server after 12 hours. **Stay signed in on this device** allows up to 30 days. Previous long-lived sessions may require a new sign-in.
- Pairing uses a session cookie. Only the newest code works. It expires after five minutes or one use. The panel counts down and removes used codes on refresh.
- **Sign out of this browser** clears one session. Turning off remote access, changing credentials or choosing **Sign out every browser** revokes all sessions. Barry reports failures to save session changes. If this happens, fix the settings folder permissions and repeat sign-out before restarting.
- Revocation stops further response delivery. Work already running on the desktop may continue.

## Connection recovery

- Barry reports invalid or incomplete responses. Check the conversation before resending a message to avoid duplicate work.
- Command requests time out after two minutes. Prompt streams time out after five minutes without data. Slow connections have a bounded response queue.
- Live updates reconnect after interruptions and refresh sessions, settings, models, extensions and active tasks. Transient terminal output during a disconnect is not replayed.
- Status polling preserves edits and stops when the panel closes.

## Pasting long text

Long text pasted into the message box stays in the draft, so it can be edited before sending. Earlier versions moved long pastes into a text attachment.
