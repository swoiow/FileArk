# FileArk

A Windows file manager in Rust that hosts the Windows shell namespace and renders it with plain Win32
controls. Fast on the common path, delegates everything else to the shell, and falls back to Windows
Explorer (embedded in the window) for folders it cannot list.

Supported: Windows 10 22H2 and Windows 11.

This is a downstream line of [CodingDiego/rexplorer](https://github.com/CodingDiego/rexplorer). The
original long README — feature tour, keys, install and revert walkthroughs, benchmark notes — lives
upstream: <https://github.com/CodingDiego/rexplorer#readme>. This README stays short on purpose;
detail lives in the docs below.

## What this line changes

- Rust 1.100.1 and the windows family (`windows`, `windows-core`, `windows-collections`) at 0.101.
- A computed layout instead of fixed dimensions: spacing, chrome heights, sidebar/tree/preview widths
  and Details column widths come from one solver fed by window size, font and measured text. Panes that
  cannot fit without squeezing the file list float over it; columns stop at their maxima and hide in
  narrow windows; widths you set yourself still win.
- A refreshed theme palette and a neutral flat-folder app icon.
- [POLICY.md](POLICY.md) is the contract for how this codebase evolves, including the debt register.

## Build

Rust 1.100.1 (pinned in `rust-toolchain.toml`), MSVC target, Windows SDK for the app icon.

```
cargo build --release --locked
cargo test --release --locked
```

## Layout

- `crates/core` — headless shell layer: folders, items, menus, notifications, file operations.
- `crates/app` — the Win32 window: controls, layout solver, rendering. No shell logic of its own.

## Docs

- [docs/USER-GUIDE.md](docs/USER-GUIDE.md) — using rexplorer day to day.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — crates, threads, messages, timers.
- [docs/EXPLORER-PARITY.md](docs/EXPLORER-PARITY.md) — behaviour checklist against Windows Explorer.
- [docs/KNOWN-GAPS.md](docs/KNOWN-GAPS.md) — known gaps, stability and deprecation rules.
- [POLICY.md](POLICY.md) — evolution contract and debt register.
- [CONTRIBUTING.md](CONTRIBUTING.md) — build, test, rules for changes, releasing.
- [CHANGELOG.md](CHANGELOG.md) — every release, newest first.
- [SECURITY.md](SECURITY.md) — reporting security problems.

## License

MIT, see [LICENSE](LICENSE). rexplorer is not affiliated with or endorsed by Microsoft. Windows and
File Explorer are trademarks of Microsoft Corporation; they are named here only to say what rexplorer
replaces.
