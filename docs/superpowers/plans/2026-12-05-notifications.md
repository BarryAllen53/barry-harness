# Windows Notifications Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Send a Windows notification when a reply finishes, when a question waits for an answer and when a turn fails, with a Settings > Notifications tab that controls all of it.

**Architecture:** Tauri's notification plugin does the platform work; one small command of our own (`notify`) takes a title, a body and a sound flag. The webview decides whether to call it, because the settings, the focus state and the assembled answer all live there. The app registers its own AppUserModelID on startup so Windows accepts the toast from a portable exe.

**Tech Stack:** Rust, Tauri 2, `tauri-plugin-notification`, Leptos (wasm), serde.

**Spec:** `docs/superpowers/specs/2026-12-05-notifications-design.md`

## Global Constraints

- Settings are camelCase on the wire and snake_case in Rust structs.
- Everything the user reads is English; chat replies stay Turkish.
- A failed toast is logged with `tracing::warn!`, never returned as an error that a turn has to carry.
- No console window may flash: every process is started through `bh_process`.
- Defaults: `enabled`, `onReply`, `onQuestion`, `onError`, `onlyWhenUnfocused`, `sound`, `preview` all `true`; `previewChars` 120, clamped to 40..=400.
- Version stays 0.6.0 and the changelog entry goes into the existing `## [0.6.0]` section.

## Review Focus

- A portable exe with no AUMID: the toast is silently dropped. Registration must run before the first send and must not fail the startup.
- A toast with no sound name is silent, not the Windows default. "Sound on" must name `Default`.
- Notifications while the user watches the window: off by default, and the focus check must not throw when the document has no focus API.
- A cancelled turn must not notify as an error or as a finished reply.
- A very long answer must not put the whole reply in the toast body.

---

### Task 1: The settings block

**Files:**
- Modify: `crates/bh-config/src/lib.rs` (`Settings`, new `NotificationsSettings`, `Default`, `sanitized`)
- Modify: `frontend/src/ipc.rs:560-645` (`Settings`, new struct)

**Interfaces:**
- Consumes: nothing.
- Produces: `bh_config::NotificationsSettings` with `enabled`, `on_reply`, `on_question`, `on_error`, `only_when_unfocused`, `sound`, `preview`, `preview_chars: u16`; `ipc::NotificationsSettings` with the same fields; `Settings.notifications`.

- [ ] **Step 1: Write the failing test**

In `crates/bh-config/src/lib.rs` tests:

```rust
#[test]
fn notifications_default_to_on_but_quiet_while_watching() {
    let settings = Settings::default().sanitized();
    assert!(settings.notifications.enabled);
    assert!(settings.notifications.on_reply);
    assert!(settings.notifications.on_question);
    assert!(settings.notifications.on_error);
    assert!(settings.notifications.only_when_unfocused);
    assert!(settings.notifications.sound);
    assert!(settings.notifications.preview);
    assert_eq!(settings.notifications.preview_chars, 120);
}

#[test]
fn a_clamped_preview_length_is_kept_in_range() {
    let mut settings = Settings::default();
    settings.notifications.preview_chars = 10;
    assert_eq!(settings.sanitized().notifications.preview_chars, 40);
    settings.notifications.preview_chars = 9_000;
    assert_eq!(settings.sanitized().notifications.preview_chars, 400);
}

#[test]
fn an_old_settings_file_without_notifications_still_loads() {
    let parsed: Settings = serde_json::from_str(r#"{"version":1,"provider":"anthropic"}"#).unwrap();
    assert!(parsed.notifications.enabled);
}
```

- [ ] **Step 2: Run the tests and watch them fail**

Run: `cargo test -p bh-config notifications`
Expected: compile error, `no field notifications`.

- [ ] **Step 3: Add the struct, the field and the clamp**

`NotificationsSettings` derives `Clone, Debug, PartialEq, Eq, Serialize, Deserialize` with `#[serde(default, rename_all = "camelCase")]`, implements `Default` with the values from Global Constraints, and `Settings` gains `#[serde(default)] pub notifications: NotificationsSettings` before the `extra` flatten. In `sanitized()` clamp `preview_chars` to `40..=400`.

- [ ] **Step 4: Mirror it in `frontend/src/ipc.rs`**

Same struct name and fields, `#[serde(default, rename_all = "camelCase")]`, same `Default`, and a `notifications` field on the frontend `Settings`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p bh-config`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/bh-config/src/lib.rs frontend/src/ipc.rs
git commit -m "feat(settings): add the notification settings block"
```

### Task 2: The toast itself

**Files:**
- Modify: `Cargo.toml` (workspace dependency), `src-tauri/Cargo.toml`
- Create: `src-tauri/src/notifications.rs`
- Modify: `src-tauri/src/main.rs` (module, plugin, setup call, handler list)
- Modify: `src-tauri/capabilities/main.json`

**Interfaces:**
- Consumes: nothing from Task 1 (the command is dumb on purpose).
- Produces: `notifications::register_app_id()`, `notifications::notify(app: tauri::AppHandle, title: String, body: String, sound: bool) -> Result<(), String>`, invoked from the webview as `notify` with `{ title, body, sound }`.

- [ ] **Step 1: Write the failing test**

In `src-tauri/src/notifications.rs`:

```rust
#[test]
fn the_registry_key_names_the_app_identifier() {
    assert_eq!(APP_ID, "com.barryharness.desktop");
    assert_eq!(key_path(), r"Software\Classes\AppUserModelId\com.barryharness.desktop");
}
```

- [ ] **Step 2: Run it and watch it fail**

Run: `cargo test -p bh-app the_registry_key`
Expected: compile error, `APP_ID` not found.

- [ ] **Step 3: Implement the module**

`APP_ID` is the plugin identifier from `tauri.conf.json`. `key_path()` builds the `HKCU` subkey. `register_app_id()` runs `reg.exe add` twice (DisplayName, IconUri with the current exe) through `bh_process::quiet_std`, logs a warning and returns when either fails, and is a no-op off Windows. `notify()` builds a notification with `.title(title).body(body)`, adds `.sound("Default")` only when `sound` is true, shows it, and maps the error to a warning plus `Ok(())`.

- [ ] **Step 4: Wire it up**

Add `tauri-plugin-notification` to the workspace and to `src-tauri/Cargo.toml`, add `mod notifications;`, `.plugin(tauri_plugin_notification::init())`, `notifications::register_app_id()` in `setup`, `notifications::notify` in `generate_handler!`, and `"notification:default"`, `"allow-notify"` to the window capability.

- [ ] **Step 5: Run the test and the build**

Run: `cargo test -p bh-app the_registry_key` and `cargo check -p bh-app`
Expected: PASS and no errors.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock src-tauri
git commit -m "feat(notifications): show Windows toasts from a portable exe"
```

### Task 3: The settings tab

**Files:**
- Modify: `frontend/src/components/settings.rs` (`Tab`, tab button, panel)
- Modify: `frontend/src/ipc.rs` (`notify` wrapper)

**Interfaces:**
- Consumes: `ipc::Settings.notifications` from Task 1, the `notify` command from Task 2.
- Produces: `ipc::notify(title: &str, body: &str, sound: bool) -> Result<(), ErrorEnvelope>`; `Tab::Notifications`.

- [ ] **Step 1: Add the wrapper and the tab**

`ipc::notify` calls `invoke("notify", &serde_json::json!({ "title": title, "body": body, "sound": sound }))`. `Tab::Notifications` goes between Appearance and About, with its button in `tab_buttons` (six `NodeRef`s) and in `order`, plus the panel div with `id="settings-panel-notifications"`.

- [ ] **Step 2: Build the panel**

Master switch first; the rest hidden while the master is off. Then `onReply`, `onQuestion`, `onError`, `onlyWhenUnfocused`, `sound`, `preview`, and a range input `min="40" max="400" step="20"` writing `preview_chars` with a label that shows the current value. One closing note: Windows itself can also block them, in Windows Settings.

- [ ] **Step 3: Build the frontend**

Run: `trunk build --release --locked`
Expected: success.

- [ ] **Step 4: Commit**

```bash
git add frontend/src
git commit -m "feat(settings): add the Notifications tab"
```

### Task 4: The three triggers

**Files:**
- Modify: `frontend/src/app.rs`

**Interfaces:**
- Consumes: `ipc::notify`, `Chat.notifications`.
- Produces: `Chat.alert(kind: Kind, title: &str, body: Option<&str>)` where `Kind` is `Reply`, `Question` or `Error`.

- [ ] **Step 1: Add the state and the helper**

`Chat` gains `notifications: StoredValue<ipc::NotificationsSettings>`, kept in step by an effect on the settings signal. `alert()` returns early when the master switch or the kind's switch is off, when `only_when_unfocused` is set and `document.hasFocus()` is true, or when the body is empty; otherwise it shortens the body to `preview_chars` when `preview` is on and calls `ipc::notify`.

- [ ] **Step 2: Fire from `finish()`**

Read the outcome from the state. `CloseReason::Failed { error }` alerts with the error message; anything that is not a cancellation alerts with the answer text; a cancelled turn alerts nothing.

- [ ] **Step 3: Fire from `apply_batch()`**

Count the question cards before and after each frame; when one arrives that was not there before, alert once with the first question's text.

- [ ] **Step 4: Build and run the tests**

Run: `trunk build --release --locked` and `cargo test -p bh-app`
Expected: success, 382 tests pass.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/app.rs
git commit -m "feat(notifications): notify on a finished reply, a question and an error"
```

### Task 5: Ship it

**Files:**
- Modify: `CHANGELOG.md`
- Modify: `.barry/memory.md`

- [ ] **Step 1: Changelog**

Under `## [0.6.0]` > `### Added`: one line for the notifications and one for the Settings tab, in user terms.

- [ ] **Step 2: Format, lint, test**

Run: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p bh-app`, `cargo test -p bh-config`
Expected: clean, clean, pass, pass.

- [ ] **Step 3: Build the release exe and copy it out**

`trunk build --release --locked`, then touch `src-tauri/src/main.rs`, then `cargo build --release --locked --package bh-app --features tauri/custom-protocol`, then copy `target\release\barry.exe` and `CHANGELOG.md` into `C:\Users\oguzhan\Downloads\barry-harness-0.6.0-windows-x64`.

- [ ] **Step 4: Commit and push**

```bash
git add CHANGELOG.md docs/superpowers
git commit -m "docs: record the Windows notifications"
git push
```
