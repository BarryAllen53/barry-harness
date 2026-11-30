# Chat redesign: gate report

State on 2026-11-30 after the review fixes, the settings revision guard and the command checks. This page records what the gates ran and what was not verified. It is not a claim that every phase of the redesign is finished.

## Gates

All of these were run on this commit from the repository root:

| Command | Result |
| --- | --- |
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | clean |
| `cargo clippy --locked -p bh-frontend --target wasm32-unknown-unknown -- -D warnings` | clean |
| `cargo clippy --locked -p bh-frontend --target wasm32-unknown-unknown --features preview -- -D warnings` | clean |
| `cargo test --workspace --locked` | 367 tests pass |
| `cargo xtask lint-comments` | no comments |
| `cargo xtask lint-secrets` | no credentials |
| `cargo machete` | no unused dependencies |
| `cargo deny --locked check` | advisories, bans, licenses and sources ok |
| `cargo xtask check` | all gates passed |
| `cargo xtask selfcheck` | all gates passed |
| `trunk build --locked` | success |

Test counts by crate: `bh-app` 137, `bh-openai` 68, `bh-tools` 48, `bh-compat` 26, `bh-auth` 21, `bh-gemini` 20, `bh-frontend` 24, `bh-store` 10, `bh-config` 8, `bh-anthropic` 1, plus four in the small helper targets.

## Evidence per redesign task

| Task | Evidence |
| --- | --- |
| 1, Chat Completions tools | `crates/bh-openai/src/chat_tests.rs` and `chat_transport_tests.rs` |
| 2, Responses tools | `crates/bh-openai/src/responses_tests.rs` |
| 3, Gemini and Cloud Code tools | `crates/bh-gemini/src/encode_tests.rs` and the stream tests, 20 in the crate |
| 4, per-model tool metadata and conformance | `src-tauri/src/conformance_tests.rs` runs one script through four routes; `catalog::mod` tests cover the family rules |
| 5, layout and usage | `frontend/src/logic/usage.rs` tests for the 42/80/95 thresholds, the missing window and cached tokens; `src-tauri/src/turn.rs` covers the usage frame |
| 6, tool cards and approvals | `frontend/src/logic/reducer.rs` tests for step order, a reused call id and a failed result |
| 7, supervised commands | `crates/bh-tools/src/supervise.rs` tests for live output, stderr, the cap, the deadline, cancellation and split UTF-8 |
| 8, task registry | `src-tauri/src/tasks.rs` tests for the limit, ownership, stop, output cap, tail read, cleanup and a restart |
| 9, task list | `src-tauri/src/todos.rs` tests for replacement, isolation, the limit, validation and a restart |
| 10, text tool protocol | `src-tauri/src/tool_text.rs` parser tests and `agent` test `a_text_tool_call_runs_and_its_result_reaches_the_next_request` |\n| 11, subagents | closed as the permitted omission in `docs/design/chat.md`; nothing is built |\n| 12, Markdown, drafts, actions | `frontend/src/logic/markdown.rs` tests for the unsafe link and the unclosed fence |

## Not verified

Live provider calls were not made. Anthropic, OpenAI, Gemini, Cloud Code, Antigravity, OpenCode Go and OpenKodo were exercised only against fake loopback servers. The Gemini function declaration schema and the thought signature replay in particular have never been sent to the real API.

The browser pass now has its first half. With `trunk serve --features preview` on 127.0.0.1:1423 and Playwright, the preview was loaded at 360, 768 and 1280 width: no horizontal overflow at any width, the chat column renders in the order message box then controls, and the settings page exposes four tabs with the ARIA tabs pattern (one selected tab with tabindex 0, the rest -1, panels toggled with hidden). ArrowRight moved selection and focus from the providers tab to the next one in the same run. Screenshots were kept outside the repository. Contrast was measured on the rendered page in both palettes: the smallest ratio was the composer hint at 6.92 (light) and 7.05 (dark), the headings sat at 17.66 and 16.55, and the selected settings tab at 7.07 and 8.44, all above the 4.5 AA threshold for body text. After a click into the page, Tab moved focus and the focused button showed a solid 2.4 px outline (rgb(29, 78, 216)). The page has two skip links (#conversation and #composer-input), an h1, and aside, header and main landmarks. A DOM audit found no unnamed button, no stray svg without aria-hidden, no duplicate id and no unlabelled control after one fix: the file input behind Attach was a visible, unlabelled 896 px control, and it is now a clipped 1 px input with a name and no tab stop. The settings route also gained the main landmark the other screens had. A long preview transcript (14 messages) exposed two layout faults, both fixed. At 1280 the page scrolled instead of the transcript, because the shell only had min-height: 100vh and its grid row grew with the content; the shell now fills the window, the transcript box scrolls (2190 over 467 px), the message box stays on screen, and the settings page scrolls inside its own section (2160 over 839 px). The narrow layout at 360 still scrolls the page with the composer sticky and no horizontal overflow. The other fault: the transcript never scrolled to the newest message, because the animation-frame call never fired; it now scrolls at once and again after layout, and the jump-to-latest button appears when a scroll event reports the reader is away from the bottom. The preview turn now arrives in ten frames spread over about 1.8 s instead of one synchronous burst, so streaming rendering is exercised in a browser. One limitation: the preview path returns before the frames land, so the generating indicator switches off at once and the jump-to-latest label cannot be checked that way; the transcript is also only a few lines taller than the viewport. Embedded approvals were checked with a preview approval frame: the card renders inside the assistant message with the tool name, its title and the Allow and Deny buttons, and deciding on it removes the card and marks the tool line denied. The first run exposed that the finished transcript did not react to that decision; the tool step now reads the state while it changes. The accessibility tree was read with Playwright's aria snapshot: the transcript is a labelled log holding a list of articles named by speaker and time, each answer exposes its heading, paragraphs, lists and a Copy answer button, and the controls carry names (skip links, New session, session open/rename/delete, Settings, Send message, Attach a file, the model button). Not covered: an actual screen reader run, and a real wheel scroll, because Playwright's mouse wheel call times out in this environment.

The text tool protocol is built and has an agent-level round trip, but it was never sent to the real Antigravity hub. The settings redesign landed in `b29f163` and `be47c10` and has not been looked at in a browser.
