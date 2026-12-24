Draft Filebox 1.7.1

Filebox is a native Windows file manager forked from [CodingDiego/rexplorer](https://github.com/CodingDiego/rexplorer), with the original MIT license and attribution preserved. This release focuses on refining the native desktop UI without changing Filebox architecture or the Windows Shell boundary.

### What changed in 1.7.1

- Refined status and command bar layout, density, context-menu metrics and scrollbar painting. See `UI-1.7.1.md` for implementation and verification details.

### Filebox baseline

- DPI-aware layout and presentation tokens, adaptive Details column widths, and resizable Finder-inspired column browsing.
- Directory-identity tab reuse, content-aware automatic views and layout fitting, gallery labels, seven-color file and folder tags, and application-owned recent-access history.
- Dedicated settings, configurable Windows context menus, terminal selection, and Simplified Chinese localization.
- Bounded, demand-driven native worker lanes, cancellation and stale-result protection, shared resource budgets, and stronger regression coverage.
- Independent `filebox.exe`, application identity, and profile. Rust packages are `fm-app`, `fm-core`, and the separate `fm-fuzz`.

### Installation and migration

- Windows 10 22H2 and Windows 11; x64 and arm64 packages are built separately. Extract the matching ZIP and run `filebox.exe`, or use `filebox-setup-1.7.1-x64.exe` (or `-arm64.exe`) when the release is published.
- Programs can be installed per-user with `install.ps1`. To register Filebox as the default file manager, use `master-install.ps1` or the built-in registration command. `restore-explorer.ps1` restores Explorer associations if Filebox cannot start.
- On first normal launch, supported settings are copied from `%APPDATA%\rexplorer` only when `%APPDATA%\filebox` is absent. The old profile is retained. If the old program owns Explorer associations, close it and use its own `--unregister` before registering Filebox. Filebox does not remove the old product's keys.
- Automatic updates remain disabled. Use manually verified Filebox release files; do not install an upstream binary over Filebox. The install scripts do not offer automatic update opt-in.
- Published artifacts will include `filebox-1.7.1-{x64,arm64}.zip`, standalone and setup executables, and `SHA256SUMS.txt`.
