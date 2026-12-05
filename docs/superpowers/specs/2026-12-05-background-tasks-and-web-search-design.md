# Background tasks that wake the agent, and a web search that works

Date: 2026-12-05

## Intent

Two things are wrong today.

`web_search` answers `No web results found for "<query>"` for every query. The default
provider scrapes the DuckDuckGo HTML endpoint, and that endpoint now refuses bots with an
HTTP 202 anti-bot page instead of results, so the parser finds nothing and the tool reports
"no results". The model believes the web has nothing on the subject, which is worse than an
error.

Background work is invisible. `task_background` starts a command, the model is told to read
it with `task_output` and stop it with `task_stop`, and the only way to learn that it ended
is to poll with `task_wait`. The Tasks panel shows `task_background` as a name and a byte
count, so a person looking at it cannot tell what is running or why. Nothing tells the
assistant that the work it started has finished.

The goal is the behaviour people know from Antigravity and Claude Code: the reply ends when
the work is handed to the background, the Tasks panel says what is running and why, and the
assistant is woken with the result instead of burning turns on polling.

## Goals

- A background command finishes, and the assistant continues on its own with the exit code
  and the tail of the output in front of it.
- While a command runs, the Tasks panel says what it is doing and why, in the assistant's own
  words, plus how long it has been running.
- Web search returns results again on a default install, with no API key.
- A blocked or empty search says what happened. It never claims the web has no results when
  the engine refused the request.
- Nothing the user stopped comes back to life.

## Non-goals

- Scheduling work for later (`schedule` style timers).
- A wake-up for a session that is not the one open in the window. Its task is flagged and the
  notice waits in that session's inbox for its next turn.
- Live streaming of task output into the transcript. The tail arrives with the wake-up; the
  rest is read with `task_output`.
- Changes to the todo list panel, to subagent runs, or to the delegation tools.

## Anti-goals

- A wake-up loop: task finishes, assistant starts another task, it finishes, and so on,
  unattended. Capped, and a user Stop suppresses wake-ups for that session.
- Resuming work after the user pressed Stop mid-turn.
- Reporting an engine refusal as an empty result set.

## Constraints

- `run_shell`/`task_background` fail in this environment ("Sudo is disabled"), so the build
  and the tests run through the `execute` tool and `project_check`.
- The turn path is channel-based: `send_prompt` streams `StreamFrame`s to the caller's
  `Channel`. Starting a turn from the Rust side would need a second sink.
- The task registry is per app, capped at 32 records, 16 unread per session, 64 KB of output
  per task, and it persists finished records to `tasks.json`.
- The session store already has a per-session inbox (`push_inbox`/`take_inbox`) whose
  messages are injected at the start of the next turn (`commands.rs`, `take_inbox` ->
  `message_for_model`), and an `agent-message` event already flows to the window.
- Settings sanitize unknown web search providers back to `duckduckgo`
  (`crates/bh-config/src/lib.rs`), and the Settings dropdown hard-codes the same list.

## Approaches for the wake-up

**A. The window starts the turn (chosen).** The backend emits `task-finished`; the frontend,
when that session is open and idle, calls the existing `send_prompt` with a hidden prompt and
puts a system notice line in the transcript. The inbox note carries the detail, so the model
reads it as the first thing in the request.

*Why:* it reuses the whole turn path (streaming, approval cards, Stop, usage, titles) with no
changes to the turn runner. *Cost:* the wake-up only fires while the app is open, and only for
the session in view.

**B. The backend starts the turn.** A second frame sink that drops frames (or forwards them
through `window.emit`), plus a re-entry into `send_prompt`'s provider, catalog, cache and tool
setup.

*Why not:* several hundred lines of duplicated turn setup, and two code paths that must agree
on who owns `conversations` for a session. The gain over A is only wake-ups for unopened
sessions.

**C. Flag only.** The panel shows `finished`; the assistant learns on the user's next message.

*Why not:* that is what happens today, and it is the thing being replaced.

## Approaches for delivering the result

**Persisted inbox note plus an event (chosen).** One note per finished task, written to the
session inbox with a distinct kind, so it survives a restart and is injected at the next turn
even when the window was closed; the event exists only to start that turn promptly.

**Event only.** Loses the result if the app is closed when the task ends, and makes the model
depend on the UI having been open.

## Web search: what changes

**The chain.** `duckduckgo` (the default) tries DuckDuckGo, detects the anti-bot answer, and
falls back to Bing's HTML results. `bing` becomes an explicit provider choice. `searx` and
`disabled` keep their current meaning. The result line names the engine that answered:
`Web results for "<query>" (Bing):`.

**The DuckDuckGo handshake.** `html.duckduckgo.com` answers 202 with its `anomaly` page when the
request carries no `vqd` token, which is what made every search look empty. The engine now loads
`https://duckduckgo.com/?q=` first, reads `vqd` from that page, and asks
`html.duckduckgo.com/html/?q=&vqd=` with a browser user agent and a `duckduckgo.com` referer.
A refusal still arrives after two or three quick queries, so after one refusal DuckDuckGo is
skipped for ten minutes (`COOLDOWN`) and Bing answers directly.

**Detection.** A response counts as blocked when the status is not 200, when the body contains
the anti-bot marker, or when the page parses to zero results while carrying a challenge
marker. Blocked is not empty.

**Bing parsing.** Results live in `<li class="b_algo">` blocks: the link and title in
`<h2><a href>`, the snippet in `<p class="b_lineclamp...">`. URLs arrive as
`bing.com/ck/a?...&u=a1<base64url>` and are unwrapped by decoding the `u` parameter.

**Engines that were tested and dropped.** Brave (`429`), Ecosia (`403`), searx.be (JavaScript
captcha), Mojeek, Startpage and Marginalia (200 with zero result blocks). Bing answered 200 with
ten `b_algo` blocks for every user agent that was tried, so it is the only fallback.

**Honest failures.** When every engine in the chain is blocked or empty, the tool returns an
error that names what each engine did. When an engine answers 200 with no results, that stays
the existing "no results" message.

## The background task model

**Starting.** `task_background` gains an optional `description` (up to 200 characters). It is
the assistant's own line about why the command runs and what happens when it lands, and it is
what the Tasks panel shows. The tool result stops teaching polling: it names the id, says the
reply can end now, and says a wake-up will arrive with the exit code and the tail.

**Waiting.** `task_wait` stays for the case where the result is needed before writing anything,
and its description says so. The prompt gains a short section: prefer `task_background` for
anything slower than a couple of minutes, write the description, say in the reply what will
happen when it finishes, and never poll in a loop.

**Finishing.** The registry keeps a finished hook, installed at startup next to the message
notifier. When a background task exits on its own, the hook writes one inbox note
(`kind: "task"`) with the exit code, the description and the last part of the output, and
emits `task-finished` to the window. A task the user stopped writes no note and sends no event.

**Waking.** The window listens for `task-finished`. For the open session, when no turn is
running and no question card is waiting, it refreshes the Tasks panel, adds a notice line to
the transcript and starts a turn whose prompt is the wake-up instruction; the inbox note is
injected by the backend as part of that request. Four wake-ups in a row without a user message
is the cap; after that the notice stays in the panel and the transcript says so. A user Stop
suppresses wake-ups for that session until the user sends something.

**Reading it as a person.** The Tasks panel row shows the id, the description (or the command
when there is none), the state, the output size, the elapsed time while running, and Stop. The
chip shows the running count. A finished task keeps its row until it is read or recycled, as
today.

## Decisions taken

- Auto-continue is on by default, capped at four consecutive wake-ups per session, with a
  visible line when the cap stops it.
- The wake-up fires only for the session in the window. Other sessions get the inbox note and
  a refresh of their task list.
- The notice appears in the transcript as its own muted entry, not as a user bubble.
- `bing` is added as a provider value; the default stays `duckduckgo` with the fallback chain,
  so nobody has to open Settings for search to work again.
- The engine that answered is named in the result header, so the model can tell Bing results
  from DuckDuckGo results when it matters.
- No new polling loop is introduced anywhere; the frontend listens to one event.

## What is left to the builder

- The exact wording of the panel row and of the notice line.
- Whether the cap should reset on any user message or only on a message in that session (this
  design assumes the latter).
- Whether elapsed time ticks live or refreshes with the task list.
- The Bing user agent string, if Bing starts refusing the default.
