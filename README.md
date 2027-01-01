<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Ledger: Discover recurring expenses and forecast annual costs"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Ledger</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Ledger/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Ledger/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Ledger/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Ledger/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#from-statement-to-forecast">From statement to forecast</a> &middot; <a href="#storage-and-development">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Ledger/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

A local Windows desktop app for reviewing recurring debits and projecting upcoming renewals.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Ledger/releases/latest/download/Ledger-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Ledger/releases/latest/download/Ledger-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Ledger/releases/latest/download/Ledger-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Ledger/releases/latest/download/Ledger-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Ledger** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Ledger.exe`. Keep `rusty-ledger-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Ledger.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Ledger-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Ledger/releases/latest/download/SHA256SUMS.txt) from the same release.

No bank login, network service or spreadsheet program is required.

## From statement to forecast

1. Drop one CSV on the window, press **Ctrl+O**, or choose **Import CSV**. A file is read only after you choose it.
2. Check the columns and first-row samples. Pick the date order, decimal mark, and whether spending is negative, positive, or split between debit/credit columns. Select a currency column or enter one code for the whole file. Never use a single code for a mixed-currency file.
3. **Check & preview** validates the whole file. Spending should be negative, credits positive. Use **Edit columns** to correct the interpretation. Nothing is saved until you choose **Import**. If a field is invalid, correct the mapping or fix a copy of the CSV and reopen it.
4. **Forecast** defaults to today. For an older statement, set **Forecast from** to its last date (`YYYY-MM-DD`) and choose **Apply**. Only transactions on or before that date inform the prediction. **Today** restores the live date. A custom date is for this session only.
5. Choose a currency to see the next rolling month, next 12 months, and dated renewals. Select a renewal to inspect its evidence in **Subscriptions**.

### Review and correct

- **Subscriptions** shows the most recent matching run, latest dates, cadence, and expected cost. **Exclude** omits a pattern. **Include missed** projects a pattern forward even when an expected payment has not appeared. **Automatic** removes the override. Rules use the merchant, currency and price and survive later imports.
- **Statements** lets you ignore or restore individual debits before detection. Credits and future rows do not count. To undo a wrong import, select one row, check the import number and count, then confirm **Remove import**. This removes its rows, their exclusions and rules that no longer have any matching debit. Source CSVs are untouched.
- **Overrides** lists all manual rules and ignored debits, including those with too little evidence for a current pattern.
- **Export renewals** creates a dated CSV for every currency, not just the selected one. **Subscriptions → Export all** includes missed and excluded patterns, evidence dates and per-pattern totals. Exports require a new filename. Formula-like merchant names are prefixed with an apostrophe.
- **Ctrl+F** focuses the filter on a searchable page. **Ctrl+B** toggles the sidebar. Use the sidebar theme button for dark or light mode.

## What counts as recurring?

Ledger groups debits by case-insensitive, whitespace-normalized merchant, exact amount and currency. At least three distinct charge dates must support a consistent run. Ledger checks both consecutive gaps and accumulated drift from the first date. Allowed posting variation is one day for weekly, two for two/four-weekly, three for monthly, four for quarterly, five for six-monthly, and seven for yearly charges. The most recent run wins, then the longest and least shifted. Calendar months preserve the billing day where possible and support month-end and leap-year dates.

A missed next charge is shown for review, **not** projected by default. Including it resumes the original schedule from the forecast date, without inventing past transactions. Forecasts sum actual scheduled amounts in half-open windows: the chosen start is included, the next month/year boundary is excluded. A weekly plan can have four or five charges in a month. There is no exchange-rate conversion or cross-currency total.

These are estimates, not verified contracts. Irregular purchases can resemble subscriptions. Price changes, merchant-name changes, missing rows and multiple plans at the same merchant and price may split or obscure a pattern. No charge is made, cancelled or disputed.

## CSV format and duplicates

Use UTF-8 with a header, comma, semicolon or tab separators, and standard CSV quoting (double embedded quotes). Quoted commas and line breaks are supported. Limit: 16 MiB, 100,000 records, 3–64 columns. Example **synthetic** input:

```csv
Date,Description,Debit,Credit,Currency
2024-01-31,"Example, monthly",7.01,,USD
2024-02-29,"Example, monthly",7.01,,USD
2024-03-31,"Example, monthly",7.01,,USD
```

Date components use `-`, `/` or `.` and a four-digit year. Split columns use magnitudes; only one side may be nonzero. Choose the decimal mark explicitly; thousands groups must have three digits. Parentheses indicate negatives. Amounts are integer minor units, not floating point. Three-letter currency codes are required; ordinary currencies use two decimals, zero-decimal currencies such as JPY, three-decimal currencies such as KWD, and CLF/UYW use their respective precision. Excess digits are rejected, not rounded.

Zero amounts are skipped. Duplicate identity is date, normalized merchant, signed amount and currency. By default only one identical row in a file is kept and previously imported rows are skipped. For genuine repeated charges, enable **Keep identical rows**. Ledger then subtracts existing occurrences one-for-one instead of importing the same statement twice. Overlaps across different accounts cannot be distinguished automatically; review the preview.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Ledger.exe --handoff "C:\Example\input"` routes local
paths through the same import flow at startup. Use supported input types only.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Ledger.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyLedger.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Ledger.exe` in the build output. Keep `rusty-ledger-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Storage and development

`%LOCALAPPDATA%\Rusty\Ledger.WinUI\ledger.json` holds the imported fields, exclusions and overrides in plain local JSON. Source paths, extra CSV columns and account credentials are not stored. Data is not sent to a service or logged. Protect the profile, backups and exported files. Close Ledger before copying or restoring the JSON. A failed load blocks edits rather than replacing the unreadable data. Appearance is saved separately.

Build with stable Rust (MSVC), Visual Studio C++ Build Tools, Windows SDK and PowerShell. The classic app uses the vendored `pulse_ui`/eframe shell, native file dialogs, `csv`, `chrono` and Serde. No external runtime service is needed.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

The release script supports x64 and ARM64 (`-Architecture arm64` with the matching target and tools). Tests use synthetic data only.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
