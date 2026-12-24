# Filebox

## 1. Origins

Filebox is a Windows file manager written in Rust, **forked from
[CodingDiego/rexplorer](https://github.com/CodingDiego/rexplorer)**.
The upstream project was created by Diego Palacios and is licensed under the MIT License.
Filebox builds on that work; the original copyright, license, and third-party notices are retained.
See the [upstream README](https://github.com/CodingDiego/rexplorer#readme) for the original feature tour.

Filebox retains the native Windows Shell and Win32 foundation rather than replacing it with a web UI.
It delegates filesystem and Shell operations to Windows and can fall back to an embedded Explorer
view for namespace locations it cannot list directly. Supported platforms are Windows 10 22H2 and Windows 11.

## 2. What changed after the fork

### UI and layout

- Centralized design tokens, DPI-aware metrics, and computed layout constraints for rows, margins,
  padding, toolbars, sidebars, and panes.
- Adaptive Details columns with measured content widths and minimum/preferred/maximum constraints;
  manual column widths remain respected.
- Finder-inspired column browsing with bounded pane counts and resizable columns.
- Consistent selection, hover, checkbox, icon, and scrollbar rendering; a refreshed flat visual style
  and Filebox application icon.
- Content-aware automatic view selection, automatic layout fitting, and gallery label options.

### Navigation and organization

- Directory tabs reuse an existing owner by canonical directory identity rather than creating duplicate
  tabs for the same ordinary local directory.
- Seven-color file and folder labels, an optional Details color column, and sidebar shortcuts to
  color collections. Labels are stored locally rather than written into file contents.
- Application-owned recent-access history with bounded recency/frequency ranking and a clear-history option.

### Settings and Shell integration

- A dedicated Filebox settings interface with application-owned appearance, layout, and view preferences.
- Configurable Windows context-menu folding, View and Sort entries, and terminal selection
  (including Command Prompt, PowerShell, Bash, and Windows Terminal when available).
- Simplified Chinese language support and more consistent UI command semantics, while preserving
  Windows Shell operations and security boundaries.

### Performance and code structure

- Bounded, demand-driven native worker lanes for navigation, search, and other expensive read-only
  operations, with cancellation and stale-result protection.
- Centralized layout and presentation ownership, shared image/cache budgets, and clearer separation
  between application UI, Shell integration, and data persistence.
- Tighter resource ownership, process shutdown, and regression checks; upgraded Rust and Windows bindings.

### Product identity and migration

- Filebox has its own executable, application identity, and profile; the workspace uses `fm-app` and
  `fm-core`, with a separate `fm-fuzz` package (FM = File Manager).
- On the first normal launch, supported profile data from `%APPDATA%\rexplorer` is copied into
  `%APPDATA%\filebox` only if the latter does not exist. The original profile is retained.
- If the old program owns Explorer associations, close it and run its own `--unregister` before
  registering Filebox. Filebox does not remove the old program's keys. The original Winget manifests
  are historical; automatic updates remain disabled.

## Project structure

- `crates/core` — headless Shell integration, filesystem operations, settings, and core contracts.
- `crates/app` — native Win32 UI, presentation, navigation, layout, and worker coordination.
- `fuzz` — fuzzing and robustness checks.

## Documentation

- [User guide](docs/USER-GUIDE.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Explorer parity](docs/EXPLORER-PARITY.md)
- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md) (includes upstream history)
- [Security](SECURITY.md)

## License

MIT, see [LICENSE](LICENSE) and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
Filebox is not affiliated with or endorsed by Microsoft. Windows and File Explorer are trademarks
of Microsoft Corporation.

## Architecture map

```mermaid
flowchart TD
  c_app["Filebox / fm-app"]
  c_core["fm-core / Shell & file operations"]
  c_nav["Navigation & Tab owner"]
  c_list["Active ListView"]
  c_ctx["Context menu"]
  c_settings["Profile / settings"]
  c_source["Search / other sources"]
  c_jobs["Bounded worker lanes"]
  c_layout["Layout solver"]
  c_folder["Shell folder provider"]
  c_app --> c_core
  c_app --> c_nav
  c_app --> c_list
  c_app --> c_ctx
  c_app --> c_settings
  c_nav --> c_source
  c_nav --> c_jobs
  c_list --> c_layout
  c_core --> c_folder
  c_core --> c_settings
```

See [Codatlas](Codatlas.md) for the current architecture diagrams, source ownership, and change-impact paths.
