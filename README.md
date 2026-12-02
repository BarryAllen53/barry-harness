# Barry Harness

[![CI](https://github.com/BarryAllen53/barry-harness/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/BarryAllen53/barry-harness/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Barry Harness is a Windows desktop chat client and command line tool for large language models, written in Rust. One window talks to Claude, ChatGPT, Gemini and the models of a local Antigravity installation, streams replies with their reasoning, and keeps every credential in the Windows Credential Manager.

The desktop app is built with [Tauri 2](https://tauri.app) and a [Leptos](https://leptos.dev) frontend compiled to WebAssembly. The provider layer is a set of small, independent crates that the app and the `bh` command line share.

## Features

- **Four providers behind one interface.** Anthropic Messages API, OpenAI Responses API, Gemini API and the local Antigravity hub, each as its own crate implementing the `Provider` trait.
- **Sign in or bring a key.** OAuth 2.0 with PKCE for Claude, ChatGPT and Google accounts, including a paste-code flow for Claude, or API keys entered in the app or read from environment variables. Tokens refresh automatically.
- **Bring your own provider.** Nine ready-made gateways, two local servers and any endpoint you define yourself, as long as it speaks the OpenAI chat, OpenAI responses or Anthropic messages protocol. A key is stored for the host you entered it for and is never sent to another one.
- **Streaming with reasoning.** Text and thinking stream as they arrive. Reasoning blocks are replayed to the provider byte for byte on follow-up turns, and blocks from another provider are left out.
- **Prompt caching.** Anthropic cache breakpoints are planned from the request structure so the cached prefix stays byte-stable across turns; cache reads, writes and the hit ratio are reported.
- **Resilient transport.** rustls TLS, HTTP/2, bounded retries with exponential backoff and jitter, `Retry-After` support, connect, first-event and idle timeouts, and cancellation that aborts the request.
- **Extensions.** MCP servers add their tools to a turn, skills are read on demand through a `skill` tool, plugins package skills, instruction files and servers, and `AGENTS.md` files reach the system prompt.
- **Trio automation.** An opt-in router picks superpowers, GSD or ponytail skills for the task and phase, gates each phase on the user's approval and test evidence, delegates to researcher, architect, implementer, reviewer and tester child agents with tight limits, and feeds back only the project learnings you accept.
- **Desktop app.** Model picker, effort and system prompt settings, projects, chat history, light, dark and high-contrast themes, font scaling, screen reader announcements and keyboard navigation.
- **Locked-down shell.** The frontend has no network access. Its content security policy allows only the app's own assets and the IPC endpoint, and its capability file grants only the app's own commands.
- **Command line.** `bh chat` streams one reply from the Anthropic API to stdout, with usage and cache statistics on stderr.

## Requirements

- Windows 10 or 11 with the [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/) (preinstalled on Windows 11).
- To build: Rust 1.100.0 with the `wasm32-unknown-unknown` target (installed automatically from `rust-toolchain.toml` by `rustup`), the Visual Studio C++ build tools, and [Trunk](https://trunkrs.dev) 0.22.2.

## Install

Download `barry-harness-<version>-windows-x64.zip` from the [releases page](https://github.com/BarryAllen53/barry-harness/releases), extract it and run `barry.exe`. The archive also contains the `bh.exe` command line.

## Build from source

```powershell
git clone https://github.com/BarryAllen53/barry-harness.git
cd barry-harness
cargo install --locked trunk@0.22.2
trunk build --release
cargo build --release --locked --package bh-app --features tauri/custom-protocol
cargo build --release --locked --package bh-cli
```

The binaries are `target\release\barry.exe` and `target\release\bh.exe`. `trunk build` compiles the frontend into `dist\`, which the release build embeds.

For development, `run.bat` serves the frontend with `trunk serve` on port 1420 and starts a debug build of the app against it. With the Tauri CLI installed (`cargo install --locked tauri-cli@2.12.6`), `cargo tauri dev` does the same with hot reload. `run-browser.bat` opens the frontend alone in a browser, without chat or sign-in.

## Configuration

### Credentials

Open **Settings** in the app to sign in or to paste an API key per provider. Credentials are stored in the Windows Credential Manager under the service `com.barryharness.desktop` and never written to disk in plain text. When no stored credential exists, the app falls back to these environment variables:

| Variable | Used for |
| --- | --- |
| `ANTHROPIC_API_KEY` | Claude through the Anthropic API, and the `bh` command line. |
| `OPENAI_API_KEY` | OpenAI models through the Responses API. |
| `GEMINI_API_KEY` | Gemini models through the Gemini API. |
| `BH_GEMINI_CLIENT_SECRET` | Google account sign-in for Gemini, see below. |

### Google sign-in for Gemini

Google sign-in uses an installed-app OAuth client. Its client id is in `crates/bh-auth/src/endpoints.rs`, but the client secret is not shipped with Barry Harness. Set `BH_GEMINI_CLIENT_SECRET` to the secret that belongs to that client id, or to the secret of your own Google Cloud OAuth client if you change the id, before you start the app:

```powershell
[Environment]::SetEnvironmentVariable("BH_GEMINI_CLIENT_SECRET", "<client secret>", "User")
```

Open a new terminal or sign out and back in so the app sees the variable. Without it, signing in with Google fails with an error that names `BH_GEMINI_CLIENT_SECRET`. When a stored Google sign-in expires and the variable is missing, the token cannot be refreshed. Barry Harness then falls back to a Gemini API key saved in the app or to `GEMINI_API_KEY`, which can change how the requests are billed, and logs that it switched. Without an API key it reports that the Google sign-in expired and cannot be refreshed: set the variable, then sign in again, or add a Gemini API key. API keys never need the variable.

### Claude sign-in

Signing in with a Claude account uses the OAuth client of Anthropic's Claude Code command line. Claude subscription OAuth works with this identity, so on this path Barry Harness sends requests the way Claude Code does: it adds the system prompt line "You are Claude Code, Anthropic's official CLI for Claude." in front of your own system prompt and sends the `claude-cli` user agent together with the OAuth beta headers. Barry Harness is not an official Claude client and is not affiliated with or endorsed by Anthropic. You are responsible for making sure this use complies with Anthropic's terms for your plan. With an Anthropic API key none of this applies: requests carry only your own system prompt and the `BarryHarness/<version>` user agent.

### Model list

The Claude, ChatGPT, OpenAI, Gemini and Antigravity entries list only the models your signed-in account or saved API key can use right now, read from the provider itself; an expiring sign-in is refreshed before the list is read. There is no built-in or public fallback list: when an account cannot be listed its provider shows no models, and the picker and Settings show the reason, for example that you need to sign in again, with a retry. The last list of each Claude, ChatGPT, OpenAI or Gemini account, whether it was read with a sign-in or an API key, is kept in `%APPDATA%\BarryHarness\catalog-cache.json` for up to seven days and offered, marked as cached, until a fresh one arrives; it holds model ids, names and limits only, under an account fingerprint salted per installation. The gateways, the local servers and your own providers follow the same rule, described under Providers.

### Antigravity

Select **Antigravity** as the provider while Antigravity is running and signed in. Barry Harness finds its local language server through `%USERPROFILE%\.gemini\antigravity\daemon\hub_*.json` and uses the account's model catalog; it never reads Google credentials. See [docs/design/antigravity.md](docs/design/antigravity.md).

### Providers

The four providers below are part of the app. Open **Settings > Providers** to switch on one of the ready-made gateways or local servers, or to add an endpoint of your own.

| Provider | Group | Protocol | Key |
| --- | --- | --- | --- |
| Anthropic | First party | Anthropic messages | API key or Claude sign-in |
| OpenAI | First party | OpenAI responses | API key or ChatGPT sign-in |
| Google | First party | Gemini API | API key or Google sign-in |
| Antigravity | Local | Antigravity hub | none, talks to the local server |
| OpenRouter | Gateway | OpenAI chat | `OPENROUTER_API_KEY` or a key in Settings |
| OpenCode | Gateway | OpenAI chat, OpenAI responses, Anthropic messages | `OPENCODE_API_KEY` with credit |
| OpenCode Go | Gateway | OpenAI chat, OpenAI responses, Anthropic messages | `OPENCODE_API_KEY` with a Go subscription; models up to 1M context |
| OpenKodo | Gateway | OpenAI chat | `OPENKODO_API_KEY` |
| OpenKodo Claude | Gateway | Anthropic messages | `OPENKODO_API_KEY` |
| Groq | Gateway | OpenAI chat | `GROQ_API_KEY` |
| DeepSeek | Gateway | OpenAI chat | `DEEPSEEK_API_KEY` |
| Mistral | Gateway | OpenAI chat | `MISTRAL_API_KEY` |
| xAI | Gateway | OpenAI chat | `XAI_API_KEY` |
| Together | Gateway | OpenAI chat | `TOGETHER_API_KEY` |
| Ollama | Local | OpenAI chat | none |
| LM Studio | Local | OpenAI chat | none |

A gateway lists its own models when you switched it on, chose one of its models or saved a key for it. A key in the environment is only where the key comes from: it never switches a provider on by itself, so one `OPENCODE_API_KEY` does not bring in both OpenCode and OpenCode Go, and Settings shows it as the `environment` source. The models come only from the provider's own list. There is no fallback list: when the request fails, the answer cannot be read or it lists no models, the provider shows the last list it sent, marked as cached, or no models, and the picker and Settings say why (the key was refused, the provider could not be reached, or for Ollama and LM Studio that the local server is not running) with a retry. A passing outage is retried a few times; a refused key is not. The public catalog at [models.dev](https://models.dev) only fills in names and limits. A list is refreshed after ten minutes, and the last one that loaded is kept in `catalog-cache.json` for up to seven days under a fingerprint of the provider, its address and its key, so a new key or another address starts from an empty list.

OpenCode is one provider. It serves each model through one of three API families, so a provider definition can name extra routes next to its default: OpenCode's entry sends chat models to the chat endpoint, Claude models to the messages endpoint and GPT models to the responses endpoint, deciding per model from the `api` field of the model list. One key and one row, and a model never lands on an endpoint that cannot serve it. OpenCode Go is a separate provider with its own key, its own model list (`go/v1/models`) and its own endpoints, routed the same way: chat to `go/openai/v1`, messages to `go/anthropic`, responses to `go/openai/v1`. You can keep only that one switched on. The two OpenKodo entries share their key the same way.

The picker drops what a chat window cannot use: decision models, embeddings, image, video, audio, realtime and transcription models are filtered out before they reach the list, and a provider with routes drops models whose family none of its endpoints serves. The picker groups by provider, so every Open Code Go model sits under one heading, and each option carries the model's family and context window: `glm-5.3 (GLM) · 1.0M ctx`.

Switching a provider off is remembered: it stays off across restarts even while its key is still in the environment or the credential store, and switching it back on restores it. A key lists the candidates and reaches the paid models, but the free-tier models answer only inside OpenCode itself and the API answers `429` elsewhere; a workspace with no credit answers `402` on every paid model. The Go subscription has its own base URL and refuses a request that does not carry the `x-opencode-session` header, so the OpenCode Go entry sends one generated per conversation; it is not a credential and does not change between turns of that conversation.

When the gateway publishes a model list with limits, the picker shows each model's context window and the request uses the gateway's own output limit instead of a default of 32k tokens: OpenCode Go publishes windows of a million tokens and outputs up to a million. The reasoning levels the list names appear in the effort menu and travel as `reasoning_effort`; a model that names none still accepts the field, one that names a set rejects a level outside it, so only the listed ones are offered.

A gateway that reports `reasoning_content` next to the answer gets `reasoning_content` named in its definition, so the thinking streams into the reasoning pane instead of being dropped. A model that spends its whole output budget thinking shows what it thought rather than an empty answer. A model a gateway does not route on that endpoint comes back as the provider's own error, in the transcript, unchanged.

To add your own provider, fill in the id, the display name, the base URL, the protocol, the header that carries the key, and either the path that lists models or a comma separated list of model ids. The typed ids are the whole list of a provider without a list path; with a list path they are not saved, since only the live list counts. Ids are lowercase letters, digits and hyphens. Base URLs must be https unless the host is loopback, a keyless provider must be in the local group, and a custom auth header must not be named `Authorization`: use the bearer style for that. Saving a key for a provider also switches it on. The provider definition lives in `settings.json`; the key does not.

### Extensions

Settings has an **Extensions** tab. Anything an extension contributes is read from disk each time a project opens, so editing a file is enough; no restart.

**MCP servers.** A server is a command that speaks the Model Context Protocol over stdio, or a URL that speaks it over Streamable HTTP. Add the id, pick the transport, and enter the command line or the URL. Its tools appear in a turn as `mcp__<server>__<tool>`. A server starts when you send a message or press **Sync servers**; a server that fails to start is listed with its error and does not stop the turn. The first sync waits 30 seconds for the servers, later syncs wait 10. On Windows a launcher that is a `.cmd` or `.bat` file, such as `npx`, runs through `cmd.exe`, so the command name alone is enough. An image a server returns, such as a browser screenshot, reaches the model on the Anthropic route; the OpenAI and Gemini routes get a text note instead. Every MCP call goes through the approval card unless the permission mode is `Allow`.

Environment variables and header values can read a token from the environment with `${NAME}` instead of storing it in `settings.json`. An unset variable refuses that server rather than sending an empty secret.

**Skills.** A skill is a folder with a `SKILL.md` file, or a single `.md` file. The optional frontmatter at the top holds the name and a one-line description:

```markdown
---
name: code-review
description: Review a diff for bugs and risky input handling
---

Read the diff, then ...
```

Skills are searched in `<project>\.barry\skills`, `<project>\skills`, `%APPDATA%\BarryHarness\skills`, then each plugin's skill folders; a project skill wins over a global one with the same name. The system prompt lists each skill's name and description. The model reads the body by calling the `skill` tool, so a large skill set costs nothing until one is used.

**AGENTS.md.** Project rules are read from `%APPDATA%\BarryHarness\AGENTS.md`, `<project>\AGENTS.md`, and `AGENTS.md` files in project subfolders up to six levels deep, skipping `.git`, `node_modules`, `target`, `dist`, `build` and `.barry`. Each file becomes a project segment of the system prompt; a nested file says which folder it applies to. Limits: 32 files, 32 KiB per file, 96 KiB in total, and a file over the limit is cut at a line boundary with a note.

**Plugins.** A plugin is a folder with a `plugin.json` file that packages the three surfaces above:

```json
{
  "name": "example",
  "version": "1.0.0",
  "description": "One line",
  "skills": ["skills"],
  "instructions": ["AGENTS.md"],
  "mcpServers": []
}
```

Put plugins in `%APPDATA%\BarryHarness\plugins\<folder>` or `<project>\.barry\plugins\<folder>`; a project plugin replaces a global one with the same name. Every path in the manifest must stay inside the plugin folder. A plugin does not carry executable code: it bundles skills, instructions and MCP server definitions, and the server entries from a plugin follow the same approval rules as the ones you add yourself. A manifest that fails to load is shown in the tab with the reason instead of being silently ignored.

**Screens.** The header opens Skills, Plugins and MCP servers. Each screen has the same three tabs. Official and recommended is a catalog that ships with the app: superpowers, ponytail, GSD and graphify for skills, and browse as the built-in plugin behind the browser server. All available lists everything discovery sees. Yours lists what your project and global folders brought in and hides the recommended entries.

Installing a catalog entry clones the upstream repository shallowly and copies every folder with a `SKILL.md` into `%APPDATA%\BarryHarness\skills`; graphify also runs `uv tool install graphifyy`. The installed folder names are recorded in `%APPDATA%\BarryHarness\.bh-catalog`, and Remove deletes exactly those folders. Install needs network access and git, and graphify needs uv; when one is missing the screen shows the command's own error on that entry.

browse is built in: when `%USERPROFILE%\.local\bin\browse.exe` is installed the server runs from it, otherwise the app starts `npx -y @opencode/browse mcp`. It therefore shows up under MCP servers and Plugins without an entry in `settings.json`. Pairing the browser extension and the browser being open still decide whether its tools can act.

**Automation.** With `graphify_auto` on (Settings, Extensions, Automation), a project's code graph stays current: after a turn, when `graphify-out/graph.json` is missing or older than a code file, Barry runs `graphify update <project>` in the background. A rebuild that finds nothing relevant leaves `graph.json` untouched, so a covered file does not start another run. Runs are per project, never two at once, at most one a minute, capped at five minutes, and only when the `graphify` command exists. The update extracts code only, so it costs no model tokens and leaves documents alone. When a graph exists, the turn's prompt tells the model to use `graphify query`, `graphify explain`, `graphify path` and `graphify god-nodes` through `run_shell` before reading files one by one. MCP servers, skills and plugins need no separate hook: they are discovered and synced on every turn.

### Files

| Path | Content |
| --- | --- |
| `%APPDATA%\BarryHarness\settings.json` | Provider, model, effort, system prompt, theme, font scale, projects, MCP server definitions, the provider definitions you added and the ones you switched on. Never a key, unless you put one in a server header yourself. |
| `%APPDATA%\BarryHarness\AGENTS.md` | Global project instructions for every conversation. |
| `%APPDATA%\BarryHarness\skills\` | Global skills, one folder with a `SKILL.md` per skill. |
| `%APPDATA%\BarryHarness\plugins\` | Global plugin packages, one folder with a `plugin.json` each. |
| `%APPDATA%\BarryHarness\.bh-catalog\` | One JSON record per catalog entry that was installed, listing the skill folders Remove should delete. |
| `%APPDATA%\BarryHarness\sessions.db` | Chat history as JSON. |
| `%APPDATA%\BarryHarness\sessions.db.bak` | Previous saved history, used when the main history is missing or damaged. |
| `%APPDATA%\BarryHarness\catalog-cache.json` | The last model list of each Claude, ChatGPT, OpenAI or Gemini account, read with a sign-in or an API key, and of each gateway, local server or own provider: model ids, names, families and limits under a hashed account or key fingerprint. Never a key or token. |
| `%APPDATA%\BarryHarness\catalog-salt.bin` | 32 random bytes that salt the account fingerprints of the model list cache, made on first use. Not a credential. |
| `%LOCALAPPDATA%\BarryHarness\logs\` | Application log. Keys and tokens are never logged. |
| `.barry/trio/STATE.md` | In the project: the Trio phase and the spec and plan file counts the phase gates compare against. Written only while Trio is on. |
| `.barry/trio/TEST_RESULT` | In the project: the reference to the last passing Cargo test result in the execute phase, which the execute gate requires. |
| `.barry/trio/learning.json` | In the project: up to 100 run summaries and 100 learning records, each pending, accepted or rejected. Only accepted records reach the main agent's prompt. A cloned repository can ship this file with accepted records, so read it in a project you do not trust. |

## Command line

```powershell
$env:ANTHROPIC_API_KEY = "<your key>"
bh chat --model claude-opus-5-5 --effort high "Explain this error"
Get-Content prompt.txt | bh chat --show-thinking
```

`bh chat` streams one reply to stdout and prints the stop reason, token usage and prompt cache statistics to stderr. The prompt comes from the arguments, or from stdin when no prompt argument is given. `--model` defaults to `claude-opus-5-5`; unknown model ids get conservative capabilities. `--effort` accepts `low`, `medium` (default) or `high`. `--show-thinking` prints summarized thinking to stderr. Ctrl+C cancels the request; the exit code is 130 after a cancel, 2 for usage errors and 1 for other failures.

## Project layout

| Path | Purpose |
| --- | --- |
| `crates/bh-types` | Provider-neutral data: messages, opaque reasoning blocks, tool specs, usage, stop reasons, error codes. Builds for `wasm32-unknown-unknown`. |
| `crates/bh-provider` | The `Provider` trait, request and event types, cache plan types, retry policy, SSE decoder and the `ApiKey` wrapper. |
| `crates/bh-anthropic` | Anthropic Messages API adapter with prompt cache planning. |
| `crates/bh-openai` | OpenAI Responses API adapter, API key or ChatGPT sign-in. |
| `crates/bh-gemini` | Gemini adapter, API key or Google sign-in. |
| `crates/bh-antigravity` | Provider that drives the local Antigravity language server. |
| `crates/bh-compat` | Turns a provider definition into one of the adapters, lists its models and binds a stored key to the host it was entered for. |
| `crates/bh-auth` | OAuth with PKCE, loopback redirect listener, token refresh and credential storage. |
| `crates/bh-config` | Versioned settings file. |
| `crates/bh-ext` | AGENTS.md, skill and plugin discovery, and the MCP client for stdio and Streamable HTTP servers. |
| `crates/bh-router` | Trio routing: task classification, the skill and role matrix, phase state and gates, and the project learning store. |
| `crates/bh-store` | Chat history store. |
| `crates/bh-cli` | The `bh` command line. |
| `frontend` | Leptos frontend built by Trunk. |
| `src-tauri` | Tauri desktop shell (binary `barry`). |
| `xtask` | Repository automation, run as `cargo xtask <command>`. |
| `docs/design` | Architecture and design documents. |

## Security

- Credentials live only in the Windows Credential Manager or in environment variables you set. Keys are never printed by `Debug`, travel only in HTTP headers marked sensitive, never in URLs, and are redacted from provider error messages.
- Provider base URLs must use https; plain http is accepted only for loopback addresses. Redirects are never followed, so a key cannot leak to another host.
- A key entered for a configurable provider is stored with the canonical origin of that provider's base URL. Changing the base URL to another host does not move the key with it: requests are refused until you enter the key again.
- No OAuth client secret is embedded in the code. Google sign-in reads its secret from `BH_GEMINI_CLIENT_SECRET` at run time.
- Signing in with a consumer account (Claude, ChatGPT, Google, Antigravity) uses the same OAuth clients or local endpoints as the vendors' own tools. Check that this use is allowed by the terms of your plan.

Report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) for the build, the quality gates and the no-comments rule, and follow the [Code of Conduct](CODE_OF_CONDUCT.md). Changes are listed in [CHANGELOG.md](CHANGELOG.md).

## License

Barry Harness is released under the [MIT License](LICENSE).
