# Barry Harness: In-app updater

Barry updates itself from GitHub releases. Only the per-user installer updates itself; the portable ZIP is a plain download and never changes in place.

## 1. Release artifacts

Every `v*` tag runs `.github/workflows/release.yml`, which checks that the tag, `src-tauri/tauri.conf.json` and the workspace `Cargo.toml` carry the same version, then builds with `cargo tauri build --bundles nsis`. The release carries:

- `barry-harness-<version>-windows-x64.zip` and its `.sha256`: the portable build with `barry.exe` and `bh.exe`.
- `barry-harness-<version>-windows-x64-setup.exe`: the NSIS installer. It installs for the current user, so no administrator prompt appears.
- `barry-harness-<version>-windows-x64-setup.exe.sig`: the minisign signature of the installer.
- `latest.json`: the manifest the app reads. It holds `version`, `notes` (the matching `CHANGELOG.md` section), `pub_date` and `platforms.windows-x86_64.{signature, url}`.

The installer is signed in the workflow with the `TAURI_SIGNING_PRIVATE_KEY` repository secret. The key has no password. The matching public key is `plugins.updater.pubkey` in `tauri.conf.json`; the app refuses any download whose signature does not verify against it.

## 2. Check and install

The endpoint is `https://github.com/BarryAllen53/barry-harness/releases/latest/download/latest.json`. The backend (`src-tauri/src/updater.rs`) uses `tauri-plugin-updater` and exposes three commands. The window never talks to the plugin directly, so the plugin's own permissions are not granted.

| Command | Arguments | Result |
| --- | --- | --- |
| `update_status` | none | The current `UpdateStatus`. |
| `update_check` | none | `UpdateStatus` after a check, or an error envelope. A check that is already running returns the current status. |
| `update_install` | none | Nothing on failure to start; an error envelope when refused or failed. On success the app exits and the installer relaunches it. |

`UpdateStatus` is `{ current_version, phase, ... }` with these phases:

| `phase` | Extra fields |
| --- | --- |
| `idle` | none |
| `checking` | none |
| `up_to_date` | none |
| `available` | `version`, `notes` (string or null) |
| `downloading` | `version`, `downloaded`, `total` (bytes; `total` may be null) |

Events sent to the window:

| Event | Payload |
| --- | --- |
| `update-available` | `{ version, notes }` |
| `update-progress` | `{ downloaded, total }` |

`update-progress` is throttled to about one event per percent (at least 128 KiB apart) and ends with a final event where `total` equals `downloaded`.

## 3. Rules

- Install is refused while any turn is running, and checked again after the download finishes. The message asks the user to wait or stop the response. Once the install starts, `send_prompt` refuses new turns until the app exits, so nothing begins during the hand-off to the installer.
- Only a copy that sits beside the installer's `uninstall.exe` can update itself. The portable ZIP, `run.bat` and development builds fail `update_check` and `update_install` with a fixed, non-retryable message ("This copy of Barry was not set up with the installer, so it can't update itself.") and never run the startup check.
- A missing `latest.json` (no release yet) is reported as "No update information is available yet."
- A tag whose version contains a hyphen (for example `0.4.0-rc.1`) is published as a pre-release and not as the latest release, so it never becomes the update endpoint.
- Two checks, or a check during a download, never overlap. A failed download returns to `available` so the user can try again.
- The session store writes through a temporary file on every change, so there is nothing buffered to flush. Refusing the install during a turn is what keeps the history consistent.
- The installer runs in passive mode (a progress bar only) and relaunches Barry when it finishes, so no separate restart step exists.
- A check runs about eight seconds after start when the `auto_check_updates` setting is on. It defaults to on, and a `settings.json` written by an older version without the key loads as on. A failed check is logged and shown to nobody; a manual check returns the error.
- Failures are logged to `barry.log` with the reason. No URLs with credentials, keys or tokens are involved.

## 4. Tests

The phase machine and the progress throttle are unit tests in `updater.rs`. The setting's default and its save and reload round trip are in `bh-config`. The release workflow itself is exercised only by a tag.
