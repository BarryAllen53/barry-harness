# Barry Harness: IPC Contract (src-tauri <-> Leptos frontend)

## 1. Principles

1. The frontend is untrusted relative to the backend. It runs in WebView2 and renders model-produced content, so any XSS equals access to every exposed command. The backend validates every command argument and makes every policy decision. The frontend never decides permissions, never reads files, never sees secrets.
2. The backend exposes a minimal, explicitly whitelisted set of app commands. No Tauri core `fs`, `shell`, `http`, `opener`-with-arbitrary-URL or `process` plugin permissions are granted to the main window.
3. DTOs are Rust types in `bh-types::ipc` shared by `src-tauri` and the Leptos frontend (one definition, compile-time checked on both sides). Wire format is JSON via Tauri's serde.
4. Streaming uses `tauri::ipc::Channel<T>` (ordered, per-call, fast path) rather than global `emit` events, so a stream's lifetime is tied to its call and no other window or listener can observe it.

## 2. Wire types

```rust
pub struct SessionStream {
    pub session: SessionId,
    pub from_seq: SessionSeq,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamFrame {
    Batch { first_seq: u64, last_seq: u64, events: Vec<UiEvent>, dropped_deltas: u32 },
    Heartbeat { at_ms: u64 },
    Resync { reason: ResyncReason, head_seq: SessionSeq },
    Closed { reason: CloseReason },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    Persisted { seq: SessionSeq, event: AgentEvent },
    Delta(DeltaEvent),
}
```

`UiEvent::Persisted` carries the log seq so the UI can dedupe and resume. `Delta` events are ephemeral (text, reasoning summary, tool arg fragments, tool progress); they carry no seq and are tied to a `(turn, index)` that the later persisted `AssistantBlock` supersedes. Rule for the UI reducer: on `Persisted(AssistantBlock)` for `(turn, step, index)` replace the in-progress buffer for that index with the final block.

Command errors always serialize as `ErrorEnvelope` (contracts.md section 6). Commands return `Result<T, ErrorEnvelope>`.

## 3. Commands

All commands are `#[tauri::command] async fn`, registered in one `generate_handler!`, each also listed in the app manifest (section 5). Names are `snake_case`; the frontend calls them through one typed `ipc` module with a function per command (no stringly-typed `invoke` elsewhere).

### 3.1 Projects and sessions

| Command | Args | Returns | Notes |
|---|---|---|---|
| `project_list` | none | `Vec<ProjectDto>` | excludes archived unless flag |
| `project_add` | `{ path: String }` | `ProjectDto` | path arrives from the native folder picker (`pick_folder` below), re-canonicalized and validated server-side |
| `project_update` | `{ id, name?, settings? }` | `ProjectDto` | settings validated against schema |
| `project_archive` | `{ id }` | `()` | |
| `project_delete` | `{ id, confirm_name }` | `()` | requires exact name to match |
| `pick_folder` | none | `Option<String>` | native dialog invoked from Rust; frontend cannot pass a start path |
| `session_list` | `{ project, cursor?, limit<=100, include_archived }` | `Page<SessionDto>` | keyset pagination |
| `session_create` | `{ project, model, effort, mode }` | `SessionDto` | |
| `session_update` | `{ id, title?, model?, effort?, mode? }` | `SessionDto` | mode change to `Auto` requires `confirm_auto: true` and is audited |
| `session_fork` | `{ id, at_seq }` | `SessionDto` | |
| `session_archive` / `session_delete` | `{ id }` | `()` | delete requires `confirm: true` |
| `session_history` | `{ id, after_seq, limit<=500 }` | `HistoryPage { events, head_seq }` | for initial load and resync |
| `session_search` | `{ query, project?, limit<=50 }` | `Vec<SearchHit>` | FTS5, query sanitized to a phrase/term list |

### 3.2 Agent turns

| Command | Args | Returns | Notes |
|---|---|---|---|
| `session_subscribe` | `{ stream: SessionStream, on_frame: Channel<StreamFrame> }` | `SubscriptionId` | replays persisted events from `from_seq` then goes live; one active subscription per (window, session) |
| `session_unsubscribe` | `{ subscription }` | `()` | |
| `turn_send` | `{ session, blocks: Vec<UserBlock>, overrides? }` | `TurnId` | `UserBlock` is text or attachment ref (`BlobHash` created by `attachment_add`); returns immediately, progress via subscription; fails with `SessionBusy` if a turn is running |
| `turn_cancel` | `{ session }` | `()` | cancels running turn, in-flight tool, and pending approvals (resolved as deny) |
| `approval_respond` | `{ approval: ApprovalId, response: ApprovalResponse }` | `()` | only accepted for currently pending approvals of the subscribed session; `GrantScope::Project` additionally audited |
| `rewind` | `{ session, checkpoint, restore_files: bool }` | `RewindReport` | refuses while a turn runs; conflicts returned for user decision via `rewind_resolve` |
| `rewind_resolve` | `{ report_id, decisions: Vec<ConflictDecision> }` | `RewindReport` | |
| `attachment_add` | `{ name, mime, bytes: Vec<u8> }` | `BlobRef` | capped 20 MiB, mime sniffed server-side (not trusted from client), images only in v1 |
| `blob_get` | `{ hash }` | `BlobPayload { mime, bytes }` | used for images; returned as bytes through IPC (<= 20 MiB) or served via the asset scheme (section 6) |

### 3.3 Providers, models, secrets, config

| Command | Args | Returns |
|---|---|---|
| `account_list` | none | `Vec<AccountDto { id, provider, label, last_four, base_url }>` |
| `secret_set` | `{ provider, label, key: String, base_url? }` | `AccountDto` (key is write-only; backend validates by a lightweight authenticated call before saving, failure returns `AuthInvalid` and stores nothing) |
| `account_remove` | `{ id }` | `()` (deletes keyring entry then row) |
| `model_list` | `{ account }` | `Vec<ModelInfoDto>` (includes capabilities subset the UI needs: efforts, reasoning display modes, vision) |
| `config_get` | none | `ConfigDto` (non-secret user config) |
| `config_set` | `{ patch: ConfigPatch }` | `ConfigDto` (typed patch, unknown keys rejected) |
| `price_table_get` / `price_table_set` | | per-model price entries |

`models_list` returns `Vec<ModelInfo>` in camelCase: `provider` (id), `providerName` (display name: "OpenCode Go", "OpenCode", "OpenRouter", "Anthropic", "OpenAI", "Google", "Antigravity", or the name of a custom provider), `group` (`lab`, `gateway`, `local` or `custom`), `family`, `id`, `label`, `efforts`, `contextWindow`, `maxOutput`, `tools` (true, false or null: null when neither the list nor a known model rule says whether the model takes tool calls), `free` (true only when the listed input and output prices are both zero; false when no price is listed) and `note` (a short sentence for the picker, or null). A reader treats `providerName`, `free`, `note` and `tools` as optional (`#[serde(default)]`) so an older backend still parses. A configurable provider's models are listed only when the provider is in `enabled_providers`, is the selected provider, or has a key stored under its own credential key or needs none, and it is not in `disabled_providers`; a key found only in the environment is used for a listed provider but never lists one.

Each `ModelInfo` also carries `stale`: true when the entry comes from the last list saved for this account and no fresh list has arrived since, or when the latest refresh failed and the previous list is shown.

The built-in accounts list only what the signed-in account or the saved API key can use, read from the provider after the sign-in is refreshed: Anthropic `GET /v1/models?lifecycle=active&limit=1000`, following `has_more` with `after_id`; ChatGPT sign-in `backend-api/codex/models?client_version=...`, keeping `slug` entries whose `visibility` is `list`, with `supported_reasoning_levels` as the efforts; an OpenAI API key `GET /v1/models`, keeping chat families without a `shutdown_date`; a Gemini API key `v1beta/models`, following `nextPageToken` and keeping models that support `generateContent` or `streamGenerateContent`, minus embedding, imagen, tts, veo, lyria and live models; Google sign-in the Cloud Code `fetchAvailableModels` object keyed by model id, keeping `gemini-` chat models not marked `disabled`; Antigravity the local hub catalog without `disabled` entries. There is no fallback list: a public models.dev entry only fills in a missing name, context window or output limit, and for the OpenAI and Gemini API key lists drops a model marked `deprecated`. It never adds a model, and no curated default list is shown when an account list is empty or fails. The account list never waits for models.dev: its download starts in the background, a list uses the copy in hand or waits at most two seconds for the first one, and without it the list is shown as the provider sent it, without the names, limits and the `deprecated` filter that models.dev would add.

A configurable provider with a `ModelSource::Live` source, which is every ready-made gateway and local server and every custom provider with a list path, lists only what its own endpoint returns, through the same catalog as the accounts: one refresh in flight per provider, a request that fails on the network, times out or is answered with 408, 409, 429 without a quota message, 500 to 504 or 529 tried at most three times with jittered backoff, and a 401 or 403 reported at once without a retry. There is no fallback list: when the request fails, the answer cannot be read or it lists no chat model, the provider shows the last list saved for it, marked `stale`, or no models with the state `error`, and never the `static_models` of its definition. A list that comes back empty clears the saved one, exactly like an empty account list. The messages say what went wrong without the key or the address: the key was refused or is missing, the provider answered with a status, could not be reached, did not answer in time or answered in an unexpected form, or, for Ollama, LM Studio and other local servers, "Cannot reach the local <name> server. Start it, then retry.". A `ModelSource::Static` provider has no list endpoint; its typed `static_models` are its list and are returned without a request.

`models_list` reads the Antigravity hub, then starts a refresh for every list that is due (ten minutes after a success, one minute after a failure) and not already in flight, waits up to eight seconds for providers that have nothing to show yet, and returns every list from one snapshot of the catalog. A provider has at most one refresh in flight; a call that finds one running starts no second one and waits up to eight seconds while that list is loading, then answers with the lists it has. A refresh that finishes in the background emits the `models-changed` event with the provider id as its payload only when it changed what that provider shows (its state, message or models), so a listener that lists again on every event does not start new refreshes, and a refresh that changes nothing emits nothing. A request is given up after thirty seconds.

`models_refresh` takes `{ provider?: String }`, marks that provider's list (or every list when `provider` is absent) as due and returns the same value as `models_list`; it is the retry action.

`provider_status` reads the stored credentials off the async runtime and returns `Vec<ProviderStatus>` in camelCase, one per built-in account with a credential and per listed configurable provider, from one snapshot of the catalog: `provider` (id), `providerName` (the same display name as `ModelInfo.providerName`, so a provider whose models have not arrived can still be named; a reader treats it as optional), `state` and `message` (a sentence for the user, or null). `state` is `ok`, `stale` (an older list is shown after a failed refresh, or a saved list waits for its first refresh), `needs_login` (the sign-in was refused or could not be renewed), `error` (nothing to show: the request failed, or the account listed no models) or `loading` (the first list has not arrived). When a revoked sign-in is replaced by the saved API key the state is `ok` and the message says "Using your saved API key because the sign-in was revoked.", since requests are then billed to the key. Messages are written for the user and never carry a key, a token or a request URL. Antigravity has an entry once its local hub has been asked for a list: `ok` with the models, or `error` with "The Antigravity hub could not be reached. Start Antigravity, then retry.".

A sign-in token is refreshed before it is used when it expires within two minutes, once per provider even when several calls need it at the same time. A passing network or server failure keeps a token that has not expired yet; a refused refresh asks for a new sign-in. A refused sign-in is remembered with the tokens it was refused for, so later calls answer at once without posting the same refresh token again; a new sign-in or other tokens in the credential store clear it. While it is remembered, a saved API key is used instead, and a renewal refused after a 401 counts the same way. A passing failure of the token endpoint with an expired token stays an error and does not switch to the API key. A model list request or a turn answered with 401 renews the sign-in once and tries again; a 403 is reported as a refusal without a renewal, and an API key is never renewed. Signing in and signing out write or delete the stored sign-in under the same per-provider lock as a refresh, so a refresh that is still running cannot write back the tokens of an account that was signed out or replaced.

The catalog reads stored credentials on a blocking thread. A chat turn reads them on its own async task, which never runs on the UI thread. The last successful list of each built-in account, whether it was read with a sign-in or an API key, is saved to `%APPDATA%\BarryHarness\catalog-cache.json` (`version` 1) and shown, marked `stale`, until a fresh list arrives after a restart. An entry is keyed by the provider and a hex fingerprint: the first 12 bytes of a SHA-256 over a 32-byte random salt kept per installation in `%APPDATA%\BarryHarness\catalog-salt.bin` (made again when it is missing or damaged), the provider and the account id (the ChatGPT account id, the Claude account or organization uuid, or the Google id token's email or subject) or the API key. A sign-in that names no account gets no fingerprint, so its list is neither saved nor read from the file; another account never sees a saved list. A list read with another credential than the one the entry was opened for, such as the API key after a revoked sign-in, is shown but not saved under it. A configurable provider's last successful list is saved the same way under the provider and a fingerprint over the same salt, the provider id, its base URL and its API key, or a keyless marker for a provider that needs none, so another key or another host never sees it; a provider whose saved key belongs to another host has no fingerprint and nothing is saved for it. An entry holds only `savedAt` and the models' `id`, `label`, `efforts`, `contextWindow`, `maxOutput`, `family`, `group` and `free`; an older entry without the last three still reads. Entries older than seven days are ignored and pruned. The frontend reads `stale`, `provider_status` and `models-changed` to show cached lists, provider states and retry.

`providers_list` returns `Vec<ProviderInfo>`; next to `enabled` it carries `keySource`: `stored`, `environment`, `not_needed` or null.

`secret_set` is the only command that accepts a secret. Its argument struct implements `Debug` redacted; the IPC layer's tracing never logs args for this command. The frontend input is a password field, cleared immediately after the call resolves.

### 3.4 Tools, MCP, hooks, policy

| Command | Args | Returns |
|---|---|---|
| `mcp_list` | none | `Vec<McpServerDto { name, state, tool_count, trusted, transport }>` |
| `mcp_upsert` | `{ server: McpServerConfigDto }` | `McpServerDto` (new or changed server starts untrusted; stdio command is shown in full for user review) |
| `mcp_trust` | `{ name, fingerprint }` | `()` (fingerprint of command+args+env keys must match what was shown; mismatch refuses) |
| `mcp_remove` | `{ name }` | `()` |
| `mcp_restart` | `{ name }` | `McpServerDto` |
| `hook_list` / `hook_upsert` / `hook_remove` | | hook definitions (security.md section 5) |
| `rule_list` / `rule_add` / `rule_remove` | | permission rules by scope |
| `audit_list` | `{ after_seq?, limit<=200 }` | `Vec<AuditDto>` |

### 3.5 Media

| Command | Args | Returns |
|---|---|---|
| `media_generate` | `{ project, session?, model, prompt, size, quality, n<=4 }` | `MediaJobId` (idempotency key generated server-side, per-call UUID, client may pass `client_request_id` to dedupe double clicks) |
| `media_edit` | `{ project, session?, model, prompt, images: Vec<BlobHash>, mask?: BlobHash }` | `MediaJobId` |
| `media_job_list` | `{ project, cursor?, limit<=50 }` | `Page<MediaJobDto>` |
| `media_job_cancel` | `{ id }` | `()` |
| `media_job_retry` | `{ id }` | `MediaJobId` (new job) |
| `media_subscribe` | `{ on_frame: Channel<MediaFrame> }` | `SubscriptionId` (job status updates; low volume, no batching needed) |

Cost confirmation: media jobs above a user-configured cost threshold (default 0, i.e. always confirm) go through the same approval flow (`ApprovalRequested` with `Capability::MediaGenerate`), not a UI-only dialog, so a compromised frontend cannot skip it.

### 3.6 App

`app_info` (versions, data dir display path, platform), `diagnostics_export` (writes a redacted bundle to a user-chosen path chosen via native dialog in Rust), `open_external` (`{ url }`: only `https` scheme, host re-validated, opened by backend via the OS default browser; no `file:` or custom schemes), `reveal_in_explorer` (`{ project }` or `{ blob }`: path derived server-side from ids, never from client-supplied strings).

### 3.7 Argument validation

Every command struct derives `Deserialize` with `#[serde(deny_unknown_fields)]`, then a `validate()` enforcing: id formats, string length caps (names 200, labels 100; the prompt has none), numeric ranges, enum membership, path-valued fields only where listed above and always canonicalized and checked against the project root. IPC payload hard limit: 32 MiB per invoke (the transport default is larger; commands that take bytes enforce their own lower cap before copying). A per-window token bucket (50 commands/s sustained, burst 200) returns `RateLimited` to a runaway frontend; streaming channels are exempt.

## 4. Events and streaming

### 4.1 Which transport

- Agent and media streams: `Channel<StreamFrame>` passed into `session_subscribe`. Channels are ordered and scoped to the call.
- A small set of global app events via `app.emit_to("main", ...)`: `app://theme-changed`, `app://update-available`, `app://keyring-state`. These carry no session content. The frontend listens with the narrowly scoped `core:event:allow-listen` permission restricted by event name allowlist.

### 4.2 Emitter pipeline (backpressure and batching)

Per subscription, the backend runs a small emitter task:

```
agent broadcast (tokio::sync::broadcast, cap 4096 persisted events)
        |
   coalescer (merges deltas)
        |
   bounded mpsc (cap 64 frames)
        |
   Channel::send (serializes + hands to webview)
```

Rules:

1. Persisted events are never dropped. They come from the log: if the subscriber lags (broadcast `Lagged`), the emitter discards its buffer and sends `Resync { reason: Lagged, head_seq }`; the frontend then calls `session_history(after_seq = last_applied)` and continues. Source of truth is the log, so loss is impossible by design.
2. Deltas are lossy-tolerant and coalesced: consecutive `TextDelta`/`ReasoningSummaryDelta` for the same `(turn, index)` are concatenated into one; `ToolProgress` chunks for one call are concatenated up to 16 KiB per frame. Tool argument fragments (`ToolArgumentsDelta`) are collapsed to a "last known byte count" indicator, not forwarded as text, unless the UI has the tool-args panel open (per-subscription flag).
3. Batching: frames flush when 16 ms (one display frame) elapsed since the first buffered item or the buffer reaches 32 KiB or 64 events, whichever comes first. A persisted event that ends a block (`AssistantBlock`, `ToolCallFinished`) forces an immediate flush so the UI never shows deltas after the final block.
4. Backpressure: the frame mpsc is bounded (64). When full (webview slow), the coalescer stops pulling from the broadcast and merges further deltas into the pending buffer (growth bounded at 256 KiB, after which deltas for that index are dropped and `dropped_deltas` is incremented in the next frame; the next `AssistantBlock` repairs the content). Persisted events are never merged away; if the pending persisted-event backlog exceeds 4096 the subscription gets `Resync`.
5. Because a slow webview cannot slow the agent: the agent publishes into the broadcast channel (non-blocking) and its own persistence path is independent. Provider reading is never blocked by the UI.
6. Heartbeat every 5 s while a turn is active so the UI can show "stalled" on a silent stream and detect a dead subscription (no frame in 15 s -> UI resubscribes with `from_seq = last_applied + 1`).
7. Ordering and idempotence: frontend reducer applies `Persisted` events only when `seq == last_applied + 1`; `seq <= last_applied` is ignored (duplicate after resync); a gap triggers `Resync`.

Large payloads: tool results and file diffs above 64 KiB are not sent inline. `ToolCallFinished.display` carries a `BlobHash` plus a 4 KiB preview; the UI fetches the rest through `blob_get` on expansion (lazy). Images are never inlined as base64 in events.

### 4.3 Frontend reducer and rendering performance

- Leptos signals per block (`RwSignal<String>` for streaming text) so a delta updates one text node. Markdown is re-rendered at most once per animation frame for the block being streamed, incremental parse limited to the last block; finished blocks are rendered once and memoized.
- Message list virtualization once more than 200 rows (windowed list), because sessions can contain thousands of events.
- Markdown to HTML goes through a sanitizing renderer (pulldown-cmark with raw HTML disabled; no `inner_html` of model text under any circumstance; links rendered as `<a data-href>` handled by the app's click handler calling `open_external`, never `target=_blank` navigation; images from model content rendered only if they are `blob:`/`asset:` handled internally, never remote `http(s)` URLs, to prevent exfiltration through image fetches).

## 5. Capability whitelist (Tauri 2)

`src-tauri/capabilities/main.json` grants one window `main`. The app-command permissions are defined by an app manifest in `build.rs` so each command is individually allowed (default is deny for app commands once a manifest lists them):

```rust
tauri_build::try_build(
    tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "project_list", "project_add", "project_update", "project_archive", "project_delete",
            "pick_folder", "session_list", "session_create", "session_update", "session_fork",
            "session_archive", "session_delete", "session_history", "session_search",
            "session_subscribe", "session_unsubscribe", "turn_send", "turn_cancel",
            "approval_respond", "rewind", "rewind_resolve", "attachment_add", "blob_get",
            "account_list", "secret_set", "account_remove", "model_list",
            "config_get", "config_set", "price_table_get", "price_table_set",
            "mcp_list", "mcp_upsert", "mcp_trust", "mcp_remove", "mcp_restart",
            "hook_list", "hook_upsert", "hook_remove", "rule_list", "rule_add", "rule_remove",
            "audit_list", "media_generate", "media_edit", "media_job_list", "media_job_cancel",
            "media_job_retry", "media_subscribe", "app_info", "diagnostics_export",
            "open_external", "reveal_in_explorer",
        ]),
    ),
)
```

Capability file:

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "main-window",
  "description": "Main window permissions",
  "windows": ["main"],
  "local": true,
  "permissions": [
    "core:event:allow-listen",
    "core:event:allow-unlisten",
    "allow-project-list",
    "allow-project-add",
    "allow-session-list",
    "allow-session-subscribe",
    "allow-turn-send",
    "allow-approval-respond"
  ]
}
```

The real file lists one `allow-<command>` per manifest command (the list above abbreviated for readability). Keeping the `#[tauri::command]` functions registered in `generate_handler!`, the `APP_COMMANDS` manifest in `src-tauri/src/app_commands.rs` (fed to `tauri-build`) and the capability permissions in step is a review requirement today: a command missing from the capability is rejected by Tauri at run time, but no automated parity check exists yet.

Explicitly NOT granted: `core:window:*` beyond `allow-set-title`, `allow-minimize`, `allow-maximize`, `allow-close`, `allow-start-dragging` (custom titlebar if used), `core:webview:*`, `core:path:*`, `core:app:*` except version, any `fs:`, `shell:`, `http:`, `dialog:` (dialogs are opened by Rust), `opener:`, `process:`, `os:`, `clipboard-manager:` (clipboard write of selected text uses the standard web `navigator.clipboard.writeText` on user gesture; reads are not needed), `global-shortcut:`, `updater:` (the updater is driven from Rust, not the frontend).

Remote content: capabilities set `local: true`, no `remote` URLs. The window loads only the bundled frontend (`tauri://localhost`/`http://tauri.localhost`).

### 5.1 CSP and webview hardening

`tauri.conf.json` `app.security.csp`:

```
default-src 'none';
script-src 'self' 'wasm-unsafe-eval';
style-src 'self' 'unsafe-inline';
img-src 'self' blob: bhblob: http://bhblob.localhost;
font-src 'self';
connect-src ipc: http://ipc.localhost;
object-src 'none';
base-uri 'none';
form-action 'none';
frame-ancestors 'none';
```

Notes: `'wasm-unsafe-eval'` is required for the Leptos CSR wasm module (no `unsafe-eval` for JS). `style-src 'unsafe-inline'` is needed for Leptos/CSS-in-attributes; accepted with the trade-off that styles cannot execute code, and markdown is sanitized. `connect-src` has no network hosts: the frontend can never talk to the internet; all outbound traffic goes through the backend, which makes exfiltration by an injected script impossible even if XSS occurred (it could still invoke whitelisted commands, which is why command-level validation and the approval model are authoritative). `dangerousDisableAssetCsp` stays false. DevTools disabled in release builds. `freezePrototype: true`. Navigation: `on_navigation` handler denies everything except the app origin; `on_new_window` denies all (external links go through `open_external`). Drag-and-drop file handling is disabled at the webview level (`disable_drag_drop_handler` left default and drops handled by Rust, which reads the dropped path list and offers `attachment` or project add, never auto-reading arbitrary files without a user-visible confirm).

Asset serving: blobs for images are served through a custom URI scheme protocol registered in Rust (`bhblob://<hash>`), which looks up the hash in the store, verifies it exists in `blobs`, and returns bytes with `Content-Type` from the stored (sniffed) mime and `X-Content-Type-Options: nosniff`, `Content-Security-Policy: sandbox`. Only image mimes are served; SVG is never served inline (it is served as `image/svg+xml` only inside `<img>`, but v1 refuses SVG attachments and generated media is raster only). The Tauri `asset` protocol is disabled in config so the webview has no path-based filesystem access; `img-src` allows only `bhblob:`.

## 6. Lifecycle and consistency

- App state in Rust: `AppState { store, sessions: DashMap<SessionId, SessionRuntime>, providers, tools, policy, mcp, media }`, managed via `tauri::Manager::manage`. A `SessionRuntime` owns the agent task, broadcast sender, pending approvals map and cancellation token.
- Window close: graceful shutdown cancels running turns (persist `TurnCancelled`), closes MCP child processes via the Job Object (security.md), flushes the writer queue, runs `wal_checkpoint(TRUNCATE)`. A hard 5 s cap then exit.
- Single instance: `tauri-plugin-single-instance` so two app instances never fight over the database; second launch focuses the first. The CLI is the one sanctioned second process (session lock handles it).
- Reload safety: a webview reload (F5 disabled in release, but crashes happen) drops all channels; on boot the frontend calls `session_list`, then `session_subscribe(from_seq = 0 or last cached)`. Running turns continue in the backend uninterrupted, because the agent task is not tied to the subscription. Pending approvals persist in `SessionRuntime` and are re-announced to a new subscriber as `ApprovalRequested` replays (they are persisted events with no matching `ApprovalResolved`).
- Approval timeout: pending approvals do not auto-expire in `Ask`/`AcceptEdits` modes (the turn simply waits, cancellable). In headless CLI use, approvals are answered on the TTY or the non-interactive default is deny.
- Versioning: `app_info` returns `ipc_version: u32`. Frontend and backend ship in one bundle so mismatch cannot happen in production; the check exists to fail fast in dev when one side is stale.

## 7. Testing the contract

Status: planned. None of these checks ship in release 0.1.0.

- Command/manifest/capability parity test (section 5).
- Property tests on coalescer: concatenation of coalesced deltas equals concatenation of originals; persisted events preserved in order; no frame exceeds 256 KiB.
- Lag test: slow consumer + fast producer; assert `Resync` and that `session_history` replay reconstructs identical state to the log.
- Reducer test in the frontend crate (native target, no browser): feed a recorded `StreamFrame` sequence with duplicates, gaps and resyncs; assert final UI state equals state derived from the log.
- Fuzz the `validate()` of each command with arbitrary JSON (cargo-fuzz or proptest) asserting no panic and that rejects produce `InvalidRequest`.
- Secret test: run the full IPC flow with a canary key; grep logs, DB, and event payloads for the canary; must not appear anywhere except the keyring.
