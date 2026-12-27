# Context compaction settings and adaptive recovery

## Intent

Make context compaction adjustable and able to recover from a provider "context too long" rejection, and give compaction its own Settings tab so every compaction control lives in one place. The existing token cap in the Instructions tab moves there.

## Goals

- One Settings tab, "Context", holding every compaction control.
- Automatic compaction uses a configurable share of the model window (buffer) instead of a fixed 15%.
- The recent conversation kept verbatim beside a summary is configurable in tokens.
- Automatic compaction can be turned off; manual `/compact` still works.
- A provider rejection for an over-long context forces one compaction and retries the request, when automatic compaction is on.
- The summary prompt asks for a fuller handoff (objective and requirements added) and, when a previous summary is already in the conversation, asks to update it instead of starting over.
- The summary request itself is trimmed to the model window so it can still run when the conversation that triggered it was already too long.

## Non-goals

- Background pre-computation of a summary before the threshold (it needs a long-lived provider handle and costs tokens when unused).
- Provider-side native compaction.
- Changing manual `/compact` behaviour beyond the new summary template.
- Moving or renaming the existing token cap setting key.

## Approaches

1. Settings only. Cheap, but leaves the "conversation too long" error unfixed and the summary prompt unchanged. Rejected as too little.
2. Settings plus adaptive recovery and a trimmed summary request (chosen). Uses the existing compaction engine; the new behaviour lives in `context_compaction.rs` and the agent loop.
3. Background pre-computed summaries. Largest gain on latency, but the provider is borrowed per turn and must be cloned into a long-lived task; summary billing without use and stale-summary invalidation add risk. Rejected for now.

## Design

- `bh_config::CompactionSettings { auto: bool = true, buffer_percent: u8 = 15, keep_tokens: u32 = 15000 }`, nested under `Settings::compaction` with camelCase keys, clamped in `sanitized()` (`buffer_percent` 1–99, `keep_tokens` 2,000–200,000). `Settings::compact_tokens` stays as the optional absolute cap.
- `trigger_tokens(window, configured, buffer_percent)`: `window - max(window * buffer_percent / 100, 16_000)`, capped by `configured` when present. Unknown window keeps the 140,000 fallback.
- `plan`/`forced_plan` take `keep_tokens`; the 20-message floor stays.
- `auto == false` skips automatic compaction, including overflow recovery. Manual `/compact` is unchanged.
- Agent loop: when a request fails with `ErrorCode::ContextExceeded`, automatic compaction is on, and recovery has not been tried in this turn, the next iteration runs compaction in forced mode (ignoring the threshold and a cached failure) and resends once.
- Summary prompt: headings Objective, Requirements, Decisions, Changes, Open work, Evidence. When the conversation already starts with a compacted summary block, a second instruction set asks to merge the newer history into it.
- `summarize` trims the messages it sends to 80% of the model window (dropping oldest messages first, keeping the last exchange), so the summary can run after an overflow.

## Settings tab

Order after Instructions: Providers, Instructions, Context, Tools and safety, ... Tab id `context`, panel `settings-panel-context`, controls:

- Checkbox "Compact the context automatically" (`compaction.auto`).
- Number "Keep this share of the window free (%)" (`compaction.bufferPercent`, 1–99).
- Number "Keep recent conversation (tokens)" (`compaction.keepTokens`, 2000–200000).
- Number "Compact after this many tokens" (`compactTokens`, existing, 4000–2000000, empty = automatic).
