# Modifications to the vendored RTK sources

Source: https://github.com/rtk-ai/rtk at revision `71ee8894753c3069f1d7170af8018e20cae2e998` (rtk 0.49.0), Apache-2.0.

Barry Harness modified the vendored copy in these ways:

- `Cargo.toml` is a standalone package. The upstream workspace table, packaging metadata, release profiles, the BUSL-1.1 `rtk-engine` and plugin crates, example plugins and the `proxy` directory were removed. `rusqlite` uses version 0.44 to share one SQLite build with Barry, `unexpected_cfgs` is allowed, and `encoding_rs` is listed for `cargo machete` because it is only reached through optional code paths.
- `src/bh_bridge.rs` was added. It registers the Apache-2.0 filter functions, maps commands to filter ids, counts filter panics and exposes them to `crates/bh-compress`. Panics inside a filter are caught and counted; the filter result is then treated as unavailable.
- A few previously private upstream functions were made `pub(crate)` so the bridge can call them. No filter logic was changed.
- `src/core/tee.rs` only enables its recovery store when the bridge enables it, so the upstream store never writes files inside Barry and Barry's own context index is the single recovery path.
- The panic handler in the filter entry point no longer writes to stderr.
- `src/lib.rs` declares the `bh_bridge` module.
- Source files were formatted with the repository's `cargo fmt` settings.

The BUSL-1.1 `rtk-engine`, plugin and proxy components are not part of this copy. Upstream telemetry and network features are not started by Barry.
