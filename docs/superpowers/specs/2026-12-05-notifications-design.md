# Windows notifications for a finished reply, a question and an error

Date: 2026-12-05

## Intent

Barry runs a turn that can take minutes, and the window is often behind the editor, the
browser or another terminal. Today the only sign that the reply is done is on screen, so
people tab back to check, which is the thing notifications exist to avoid. Asking a
question is worse: the turn is blocked, nothing happens until someone answers, and nothing
says so. A failed turn is worse still, because there is no sign at all.

The model here is the one every other harness ships: send a Windows notification when the
reply finishes, when a question needs an answer, and when the turn fails, and let the user
choose which of those they want.

## Goals

- A notification when a reply finishes, carrying the first line or two of the answer.
- A notification when a question is waiting for an answer.
- A notification when a turn fails, carrying the error message.
- A Settings > Notifications tab with every switch that matters: a master switch, one
  switch per trigger, a sound switch, a preview switch with its length, and a rule about
  when to stay quiet.
- Nothing shows while the user is looking at the window, unless they ask for that.

## Non-goals

- Notifications for a background task that lands, for a finished update, or for a new
  marketplace item. The three triggers above are the whole set.
- Clicking a notification to focus the window and open the session. The plugin can report
  a tap, but it costs a listener thread per notification for a feature nobody asked for.
- Linux and macOS behaviour beyond what the plugin gives for free.
- A notification history inside the app.

## Anti-goals

- A toast for every streamed token, or one per tool call. Only the end of a turn, a new
  question and a failure.
- A notification while the user is typing in Barry and watching the reply arrive.
- A notification for a turn the user cancelled themselves.
- A startup that fails when notifications are unavailable.

## Constraints

- The delivered build is a portable exe in a Downloads folder, not an installed app, so it
  has no Start Menu shortcut and no registered AppUserModelID (AUMID) from an installer.
- Tauri's notification plugin sends the app identifier as the toast AUMID once the exe is
  outside `target\debug` or `target\release`.
- Turning a reply into toast text happens in the webview, where the answer is assembled.
- Settings live in `bh-config` and are mirrored by `frontend/src/ipc.rs`.

## Measured before designing

A throwaway `notify-rust` program sent two toasts from a folder outside `target`: one with
the app identifier, one without. Windows dropped both; no per-app entry appeared under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings`. After adding
`HKCU\Software\Classes\AppUserModelId\com.barryharness.desktop` with a `DisplayName`, the
same program's toast was accepted and the entry appeared. FanControl and Gemini on this
machine register the same key.

So the app must register its AUMID once, in the user's own registry hive, before the first
toast is worth sending. It is one key with a display name and an icon path, written on
startup, and only on Windows.

The plugin's desktop path always calls `notify_rust::Notification::sound`, and
`notify-rust` maps "no sound name" to an explicitly silent toast. A silent toast is
therefore the default, and "Default" has to be named to get the Windows sound.

## Approaches

**A. Plugin, with the triggers in the webview (chosen).** `tauri-plugin-notification` is
added, plus one small command of our own that takes a title, a body and a sound flag. The
webview fires it from the three places it already knows about: the end of a turn, a new
question card, and a failed outcome. It already reads the settings signal, and it knows
whether the document has focus.

**B. All triggers in the backend.** The agent loop and the message layer would raise the
notifications. The webview would not change, but "the turn ended" would have to be
reconstructed from the backend side, and the toast body could not carry the assembled
answer, because that text exists only in the webview.

**C. `notify-rust` directly, no plugin.** One dependency instead of a plugin, but the AUMID
handling, permission reporting and action plumbing the plugin already has would be written
by hand.

A was picked: the shortest change that keeps the text, the focus state and the settings in
one place, with the plugin doing the platform work.

## Design

### Settings

A `notifications` block in `Settings`, mirrored in `frontend/src/ipc.rs`, all camelCase:

| field | default | meaning |
|---|---|---|
| `enabled` | `true` | master switch |
| `onReply` | `true` | notify when a reply finishes |
| `onQuestion` | `true` | notify when a question waits for an answer |
| `onError` | `true` | notify when a turn fails |
| `onlyWhenUnfocused` | `true` | stay quiet while the window has focus |
| `sound` | `true` | play the Windows notification sound |
| `preview` | `true` | put the start of the answer in the body |
| `previewChars` | `120` | how much of the answer, clamped to 40..=400 |

`enabled` off hides the rest of the tab and sends nothing. Every trigger is checked against
its own switch, then against the focus rule.

### Backend

- `tauri-plugin-notification` is registered in `main.rs`.
- `src-tauri/src/notifications.rs` holds two functions. `register_app_id()` writes the
  AUMID key with `reg.exe` (hidden, `bh_process::quiet_std`), logs a warning and carries on
  when that fails, and runs once in `setup`. `notify(app, title, body, sound)` shows the
  toast through `NotificationExt`, with the sound named "Default" only when the user wants
  sound; a failed show is logged, never surfaced as an error the turn has to carry.
- The command is exposed to the webview as `notify` and added to the window capability.

### Frontend

`Chat` gains a `notifications: StoredValue<ipc::NotificationsSettings>` that an effect keeps
in step with the settings signal, and an `alert(kind, title, body)` helper that applies the
switches, the focus rule (`document.hasFocus()`) and the preview shortening, then calls the
command. It is called from three places:

- `finish()`: the outcome decides between error and finished reply. A cancelled turn sends
  nothing. The body is the start of the answer, or the error message.
- `apply_batch()`: a question card that was not there before sends the question toast, once
  per arrival.
- The cancel path's own error keeps using the screen reader announcement only; it is not a
  turn failure.

### Settings tab

A sixth tab, "Notifications", placed after Appearance. It holds the master switch, the
three trigger switches, the focus rule, the sound switch, the preview switch and a slider
for the preview length, all in the existing `field`/`settings-group` markup. A short note
says the notifications come from Windows and can be turned off there too.

## What is left to the builder

- Whether to add a "Send a test notification" button. It is not in the design; it is a nice
  thing to have, not a requirement.
- The exact wording of the three titles and bodies, as long as they say what happened and
  are short.
