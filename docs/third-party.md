# Third-party components

## Radix Colors

The light and dark themes use adapted Slate and Teal values from [Radix Colors 3.0.0](https://www.npmjs.com/package/@radix-ui/colors/v/3.0.0). The colors are bundled locally.

MIT License

Copyright (c) 2021 Radix

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## RTK command filters

Barry compresses recognised command output with the open-source command filters of RTK (Rust Token Killer).

- Project: https://github.com/rtk-ai/rtk
- Revision: `71ee8894753c3069f1d7170af8018e20cae2e998` (version 0.49.0)
- License: Apache License 2.0, with the upstream `LICENSE` and `DISCLAIMER.md` kept beside the source in `third_party/rtk`.
- Used part: the `rtk` library sources and the `rtk-text` helper crate, compiled into Barry as `crates/bh-compress` depends on them. The upstream application entry point and its plugins are not part of Barry.

Only code published under Apache-2.0 is included. The upstream `rtk-engine` and plugin crates are distributed under the Business Source License 1.1 and are excluded.

### Changes from upstream

The vendored copy keeps the upstream license, disclaimer and source layout. The differences are listed in `third_party/rtk/MODIFICATIONS.md`.

### Where Barry uses it

`crates/bh-compress` registers the upstream filters and applies the one that matches the captured command. Tool output is always captured by Barry first; the filters only transform the captured text and never run a command. The original output stays in Barry's own per-run context index for recovery.
