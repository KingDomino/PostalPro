# Postal Pro — PostalMate Companion & QR Hub Specification

> **Version:** `v0.1.0` (Unified Native Rust Executable — `PostalPro.exe`)
> **Repository:** [`KingDomino/PostalPro`](https://github.com/KingDomino/PostalPro)
> **Target Environment:** Windows 10/11 (x64 / ARM64), PostalMate v14.8.2.5 (`PM_Win.exe`), CashMate (`Cashmate.exe`), PMTools v18.8.2102, Firebird 3.0.13 SuperServer
> **Primary Codebase:** `qr-hub/` (Rust + `eframe`/`egui` + Win32 `windows 0.58`)
> **Legacy Reference Prototype:** `src/` (historical C# .NET Framework 4.8 WinForms/Win32 prototype — superseded by Rust `PostalPro.exe`)

---

## 1. Executive Summary & Architectural Reality

### 1.1 PostalMate Ecosystem Audit (Verified on Workstation)

| Component | Binary / Path | Technology Stack | Integration Surface |
|---|---|---|---|
| **PostalMate** | `C:\Program Files (x86)\PC Synergy\PostalMate\PM_Win.exe` (v14.8.2.5, 54.8 MB) | **Native 32-bit Embarcadero Delphi (VCL)** + embedded Chromium (`libcef.dll`) & WebView2. *Not .NET.* | Standard Win32 `HWND`s on VCL forms (`Standard` / non-elevated integrity); Firebird 3.0 DB; no public REST/SDK/COM API |
| **CashMate** | `C:\Program Files (x86)\PC Synergy\PostalMate\Cashmate.exe` (v14.8.2.5, 32.1 MB) | **Native 32-bit Embarcadero Delphi (VCL)**. *Not .NET.* | Top-level buttons (`TBitBtn`), tabs (`TCRPageControl`), receipt tape (`TListBox`); POS SKU/keypad buttons are **windowless `TGraphicControl`/`TSpeedButton`** (invisible to UIA) |
| **PMTools** | `C:\Program Files\PMTools\PMTools.exe` (v18.8.2102) | **Modern .NET 8** (`WinForms` + `WebView2`, `FirebirdSql.Data.FirebirdClient`) | Connects directly to PostalMate's Firebird DB (`PCS.FDB`) for read-heavy reporting, PIMM$, and QuickBooks sync |
| **Database** | `C:\ProgramData\PC Synergy\PostalMate\DB\PCS.fdb` (270 MB, ODS 12.0) | **Firebird 3.0.13 SuperServer** (32-bit Windows service, TCP port `3050`, alias `PCS`, `DefaultDbCachePages = 30K`) | MVCC allows non-blocking **read-only** SQL queries; **direct writes are unsafe** and prohibited for transactional records |

### 1.2 Why PostalMate Cannot Simply Be Replaced
Inspecting `C:\ProgramData\PC Synergy\PostalMate\Log\` confirms PostalMate executes live, authenticated retail-channel carrier APIs tied directly to store commissions, manifests, and bookkeeping:
* **FedEx:** Onsite 2.0 drop-offs (`validateTenderedScanEvents`, `tenderedScanEvents`, `seEndOfDayReq`), Hold at Location (`halscanevents`), and FedEx QR label redemption (`ReqQRCode_FEDEX_EXPRESS`).
* **UPS:** ASO rates/shipments, Access Point / RPDO drop-offs, and pickup manifests.
* **USPS / DHL / Regional / Returns:** Endicia, USPS Label Broker QRs, DHL retail, Happy Returns (`HappyReturn_LoginReq` / `HappyReturn_Label`), and Annex Brands / PostalAnnex franchise batch reporting (`_ReqFREDBatch`).
* **Bookkeeping & Hardware:** CashMate POS tender, PAX EMV terminal (`POSLink.dll`), NTEP legal-for-trade scale lock, and QuickBooks sync.

### 1.3 Core Strategic Principle: Hybrid External Companion
* **Never** patch, hook internals, DLL-inject into, or decompile `PM_Win.exe` / `Cashmate.exe` (respecting `License.txt` Sections 3 & 5).
* **Never** write directly to PostalMate's transactional tables in `PCS.FDB`.
* **Do** build fast, external Win32 overlays, hotkeys, ephemeral QR tools, and (future) read-only Firebird views that sit alongside PostalMate and automate repetitive counter flows cleanly.

---

## 2. Verified Live Win32 Map of PostalMate (`PM_Win.exe`)

### 2.1 Discovered Top-Level Delphi Forms & Dialogs
All forms run at **Standard (non-elevated)** Windows integrity level (no UAC needed for Win32 automation):
* `TFormMainShip` — Main shipping hub (`TBitBtn`: *"Drop-off with carrier label"*, *"Parcel or document"*, *"Quick Postage"*, *"Consolidate packages"*, *"P.O.S."*), plus `TTabSheet` *"Other Activities"* and hidden `File → New Shipment → Drop-Off` menu item.
* `TFormDropOff` — Carrier Drop-Off screen (primary target).
* `TFormShipToFindMain` — Recipient / Ship-To lookup screen (`TCheckBox` *"Show only records for this customer"*).
* `TFormCustomerFindMain` — Customer lookup screen (hovering the list spawns `THintWindow` + `SysShadow` / `MicrosoftWindowsTooltip`, which must be ignored when checking for blocking modals).
* `TFormPMReceiptPrintConfirm` — *"Receipt Options"* modal popup after clicking Record.
* `TFormDropOffQRCode` — PostalMate's native *"Scan or enter QR code"* dialog (FedEx / USPS QRs).
* `TFormOnlineError` — *"Online Transaction Incomplete"* dialog (e.g., `CommercialInvoice-Error Code:58203 / Invalid tracking number` when recording a non-1Z code under UPS; `TBitBtn` `"OK"` + `"Help"`, `"Exit this screen."` pre-selected).
* `#32770` `"Confirm"` (`DirectUIHWND` + `Button` `&Yes`/`&No`) — Windows TaskDialog warning when switching a non-1Z row from `Auto-detect` to `UPS`.
* `#32770` `"Error"` (`DirectUIHWND` + `Button` `OK`) — Windows TaskDialog warning *"UPS Access Point™ upload failed..."* (verified strictly via UIA `IUIAutomation` text match before auto-dismissing).
* `TFrmWaitDialog` — Transient carrier-submission wait spinner.
* **Mid-shipment forms:** `TFormCustomerFindMain`, `TFormShipToFindMain`, `TFormDimensionsPackageMain`, `TFormDimensionsObjectMain`, `TFormWeightMain`, `TFormRateComparison`, `TFormDeclaredValueMain`, `TFormPackageDetails`, `TFormAddonSelection`, `TFormInternationalCustoms`, `TFormStorePack`.

### 2.2 Exact Verified Controls on `TFormDropOff`

| Role | Win32 Class | Caption / Parent | Measured Geometry (1680×1002) |
|---|---|---|---|
| Tracking input | `TEdit` | Parent `TGroupBox` *"Scan or enter tracking number"* | `(196, 220, 380×36)`, **`EM_GETLIMITTEXT = 70`** |
| Submit tracking | `TBitBtn` | `"OK"` | `(581, 220, 88×36)` |
| PostalMate native QR | `TBitBtn` | `"Print QR code label"` | `(674, 220, 262×36)` |
| Scanned packages table | `TDBGrid` | Child `TDBGridInplaceEdit` `(615, 302, 210×27)` + popup `TPopupDataList` `(615, 329, 210×163)` | `(196, 272, 740×359)` |
| Delete row | `TBitBtn` | `"Delete"` | `(196, 649, 158×68)` |
| No receipts toggle | `TCheckBox` | `"No receipts"` | `(194, 747, 240×29)` (supports `BM_GETCHECK` / `BM_CLICK`) |
| Footer bar | `TPanel` | Bottom action panel | `(147, 872, 1386×105)` — open left zone `x=159..930` hosts our HUD |
| Record batch | `TBitBtn` | `"Record"` | `(943, 881, 193×87)` |
| Close screen | `TBitBtn` | `"Close"` | `(1136, 881, 192×87)` |

### 2.3 Exact Verified `TDBGrid` & Carrier Dropdown Geometry
* **Header bottom border:** `y = 29`
* **Left row-indicator gutter:** `x = 0..35` (active row marked by solid black `►` triangle)
* **Column 1 — Tracking Number:** `x = 36..418` (`4.9% .. 56.5%`)
* **Column 2 — Carrier Dropdown:** `x = 419..629` (**`56.5% .. 85.5%`**, center `~71%`)
  * `TDBGridInplaceEdit` is a Delphi lookup column that **ignores typed characters** even though `ES_READONLY=False`.
  * Clicking the right-hand dropdown arrow opens `TPopupDataList` (`7` carrier rows; Row 0 = `Auto-detect` highlighted in Windows selection blue `#0078D7`, Row 1 = `UPS` immediately below it).
* **Column 3 — Charge / Status:** `x = 630..723` (`85.5% .. 97.7%`)
* **Vertical Scrollbar:** `x = 724..740`

### 2.4 Exact Verified `TFormPMReceiptPrintConfirm` ("Receipt Options")
* **Both `Printed` and `Emailed` are custom Delphi `TSSCheckBox` controls** (`Style = 0x54010000`) — standard Win32 `BM_GETCHECK` always returns `0`.
* **Both start checked by default** when the dialog opens (`PrintWindow` reveals solid black `✓` glyphs in `x = 4..26, y = 4..28`).
* **Safe auto-dismiss protocol (verified live in ~75 ms):**
  1. Capture both `TSSCheckBox` controls via `PrintWindow` + `GetDIBits`.
  2. Uncheck `Emailed` and ensure `Printed` is checked.
  3. **Hard verification gate:** Re-read both checkboxes and **only click `OK` if `Printed == true && Emailed == false`**. Otherwise abort safely.

---

## 3. Unified Postal Pro v0.1.0 Architecture (`qr-hub/`)

All PostalMate automation, QR Hub scanning/printing, system tray lifecycle, installer/migration, and SHA-256 GitHub auto-updates are unified into a **single native Rust binary (`PostalPro.exe`)**.

### 3.1 Application Lifecycle, Branding & Installer
* **Quiet System Tray Mode (`tray.rs`, `main.rs`, `app.rs`):**
  * Always launches quietly into the Windows system tray (never pops open QR Hub on startup; window initialized off-screen and enforced hidden until summoned).
  * Single-instance mutex: attempting to launch `PostalPro.exe` while already running displays a clean notice (*"Postal Pro is already running (check your system tray)."*) instead of opening QR Hub or spawning a duplicate process.
  * Clicking `X` on Settings or QR Hub **never kills Postal Pro** — it hides to tray (only **Tray → Exit Postal Pro** terminates the app).
  * Left-clicking the tray icon opens **Postal Pro Settings** (QR Hub is decoupled from the tray and only exists on PostalMate's Drop-Off screen).
* **Self-Installer & Redundant QR Hub Cleanup (`installer.rs`):**
  * Installs to `%LOCALAPPDATA%\PostalPro\PostalPro.exe`, creates `Postal Pro.lnk`, and registers `HKCU\...\Uninstall\PostalPro`.
  * Automatically detects and removes legacy standalone **QR Hub** installations (`QR Hub.exe`, `QR-Hub.exe`, `PostalAnnexQRScanner.exe`, `%LOCALAPPDATA%\QR Hub\`, shortcuts, Installed Apps / Run registry entries) while preserving `%APPDATA%\QR Hub\config.json` for automatic config migration.
* **Config & Auto-Updater (`config.rs`, `updater.rs`, `.github/workflows/`):**
  * Stores configuration at `%APPDATA%\PostalPro\config.json` (auto-migrating from `%APPDATA%\QR Hub\config.json` and updating `github_repo` to `KingDomino/PostalPro`).
  * Runtime log at `%APPDATA%\PostalPro\postalpro.log`.
  * GitHub Releases auto-updater checks `KingDomino/PostalPro` for `PostalPro-windows-x64.exe` / `PostalPro-windows-arm64.exe` with mandatory `checksums.txt` SHA-256 verification.
  * Root GitHub Actions workflows: [`.github/workflows/ci.yml`](.github/workflows/ci.yml) and [`.github/workflows/release.yml`](.github/workflows/release.yml).

### 3.2 PostalMate Module Structure (`qr-hub/src/postalmate/`)
* **`mod.rs`** — Cross-platform `PostalMateHandle`, `PostalMateCommand`, `PostalMateEvent`, `PostalMateStatus`, `should_auto_intercept_in_postalmate()`, `is_streaming_qr_prefix()`, and `should_set_ups_carrier()`.
* **`bridge.rs`** — Resilient Win32 PostalMate controller:
  * **Close/Reopen Resilience:** Timeout-safe cross-process `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG | SMTO_BLOCK, 50ms)` + `IsHungAppWindow` checks prevent low-level hook eviction when `PM_Win.exe` exits or hangs; multi-PID discovery prefers the PID with active `TForm*` windows; `reset_for_restart()` clears cached HWNDs on PID transitions.
  * **Ship-To Customer Filter Auto-Check (`TFormShipToFindMain`):** One-time per-visit check (~180 ms settle delay) that checks `"Show only records for this customer"` if unchecked (leaving manual unchecking alone afterward and preserving search box focus).
  * **Other Activities Tab Placement & Home/All-Screen Update Banner (`settings_btn.rs`, `update_banner.rs`):** Tracks `TFormMainShip` → `TPageControl`, `TTabSheet` `"Other Activities"`, and footer `TPanel` to anchor `"Postal Pro Settings"` below the 5 buttons and dock the green `"Update Available"` banner directly beside it below the shipping buttons (plus on `TFormDropOff` and all active shipping screens). Clicking the banner downloads, SHA-256 verifies, replaces `PostalPro.exe`, exits cleanly, and relaunches via `explorer.exe`'s non-elevated shell token with `-Verb RunAs` so Windows prompts for Administrator privileges again.
  * **QR Hub → Drop-Off Injection & Auto-UPS Workflow:**
    1. Injects the copied/extracted code into `TrackingEdit` + clicks `OK`.
    2. For `1Z...` codes: skips carrier override (PostalMate already auto-detects UPS).
    3. For all other QR codes: temporarily hides QR Hub so it cannot occlude `TDBGrid`, clicks the active row's Carrier cell and dropdown arrow to open `TPopupDataList`, measures Row 0 (`Auto-detect` blue highlight) via `PrintWindow`, and clicks Row 1 (`UPS`).
    4. Automatically dismisses all 3 non-1Z UPS warnings without touching unrelated PostalMate dialogs:
       * `#32770` `"Confirm"` (`&Yes`/`&No` TaskDialog via `click_task_dialog_button`, handling inactive TaskDialogs).
       * `TFormOnlineError` (`"Online Transaction Incomplete"`, strictly while `TFormDropOff` is open).
       * `#32770` `"Error"` (`"UPS Access Point™ upload failed..."`, verified via background-thread `IUIAutomation` text match).
    5. Automatically restores QR Hub to the foreground after dismissing the warnings so you can keep scanning consecutive QRs until you close it.
* **`hud.rs`** — Native Win32 GDI `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` Drop-Off footer HUD bar. Includes **Record + Email**, **QR Hub [F3]**, **PM QR**, **Receipt: PRINT**, **Delete**, **Scan Box**, **Carrier ▾ [F4]**, **No-Email** toggle, and status feedback. (Redundant *Record & Print* button and buggy *1-Click* carrier mouse hook removed; `Ctrl+Enter` and `F4` keybinds preserved.)
* **`update_banner.rs`** — Native Win32 GDI compact green `"Postal Pro vX.Y.Z Available"` banner shown below the shipping buttons beside Settings on `TFormMainShip` and across all PostalMate screens; clicking downloads, verifies, exits, and relaunches with a UAC admin prompt.
* **`settings_btn.rs`** — Native Win32 GDI `"Postal Pro Settings"` button rendered in the whitespace below the 5 existing buttons on `TFormMainShip` → `"Other Activities"`.
* **`tray.rs`** — Native Win32 `Shell_NotifyIconW` tray icon, tooltip, update balloon notifications, and right-click menu.
* **`worker.rs`** — Dedicated Win32 message-pump thread hosting `WH_KEYBOARD_LL` (no `WH_MOUSE_LL`), `SetWinEventHook(EVENT_SYSTEM_DIALOGSTART / EVENT_OBJECT_SHOW)`, 75 ms polling timer, automatic hook reinstallation on PostalMate PID open/restart, and ephemeral QR Hub focus-loss auto-close.

### 3.3 Ephemeral QR Hub Behavior
QR Hub is strictly scoped to PostalMate's Drop-Off screen so it can never clutter normal counter workflows or be left open accidentally:
* **Only accessible on Drop-Off:** Opened via the Drop-Off HUD `"QR Hub [F3]"` button or pressing `F3` on `TFormDropOff` (automatically closes if `TFormDropOff` closes).
* **Hidden from Windows Task Switcher & Taskbar:** Uses `.with_taskbar(false)` plus `WS_EX_TOOLWINDOW` (clearing `WS_EX_APPWINDOW`) so it never appears in `Alt+Tab` or the Windows taskbar.
* **`Esc` returns to Drop-Off:** Pressing `Esc` in QR Hub (when no sub-modal is open) hides QR Hub immediately and returns focus to PostalMate's `Tracking` box.
* **Click-off auto-close:** Clicking anywhere outside QR Hub closes it immediately (while honoring grace periods and modal checks during UPS carrier switching and warning auto-dismissals so QR scans return seamlessly to QR Hub).
* **Single-click reopen:** `HideWindow` events only reset UI state without queuing delayed `ViewportCommand::Visible(false)` commands, and `summon_main_window` emits before `ShowWindow` so reopening after click-off works cleanly on the first click or `F3`.

### 3.4 Postal Pro Settings UI (`qr-hub/src/ui/settings.rs`)
Dedicated standalone 3-tab Settings window reachable from **Other Activities → Postal Pro Settings** or by clicking the **Postal Pro** system tray icon:
1. **PostalMate:** Integration enable/disable, Drop-Off HUD, Drop-Off `'Amazon/UPS QR Codes'` button, Receipt Options auto-skip, Ship-To customer filter auto-check, QR Hub auto-inject & UPS carrier switch, UPS warning auto-dismiss, PMTools Check All button, overlay position reset.
2. **QR & Printer:** Thermal printer selection, 4×6 label test print, millimeter alignment offsets.
3. **Updates & App:** Version info, GitHub repository (`KingDomino/PostalPro`), manual update check & SHA-256 one-click update installer, changelog viewer.

### 3.5 Complete Keyboard Shortcut Reference

| Shortcut | Scope | Action |
|---|---|---|
| **`F3`** | `TFormDropOff` ↔ QR Hub | Summons ephemeral QR Hub (scoped strictly to Drop-Off); re-pressing `F3` closes QR Hub back to Drop-Off |
| **`Esc`** | QR Hub | Closes QR Hub immediately and returns focus to PostalMate Drop-Off's tracking input |
| **`Ctrl+Enter`** | `TFormDropOff` | Record & Print immediately (auto-skips `Receipt Options` email popup) |
| **`Ctrl+Shift+Enter`** | `TFormDropOff` | Record & explicitly show `Receipt Options` (for email receipts) |
| **`Ctrl+Q`** | `TFormDropOff` | Open PostalMate's native *"Print QR code label"* menu |
| **`Ctrl+R`** | `TFormDropOff` | Toggle *"No receipts"* checkbox (keeps scan box focused) |
| **`Ctrl+D`** | `TFormDropOff` | Delete selected drop-off row |
| **`F2`** / **`Ctrl+L`** | `TFormDropOff` | Focus tracking number scan box |
| **`F4`** | `TFormDropOff` | Jump directly to active row's **Carrier** column and open dropdown |
| **`Esc`** | `TFormDropOff` | Close Drop-Off screen (only when no modal/dropdown is open) |
| **`Y`** / **`N`** | QR Hub Prompt | Fast keyboard confirmation on *Customer Packed* / *Happy Return* prompts |

---

## 4. Changelog Summary (v0.1.0 Milestone)

Completed in this release:
* [x] Fixed Postal Pro losing track of PostalMate across `PM_Win.exe` close/reopen cycles (timeout-safe cross-process Win32 reads, multi-PID discovery, automatic hook reinstallation on PID transitions).
* [x] Re-implemented and unified QR Hub under **Postal Pro** (`PostalPro.exe`, v0.1.0) with quiet system tray mode, close-to-tray behavior, and single-instance "already running" notice.
* [x] Added automatic detection and removal of redundant legacy standalone **QR Hub** installations during Postal Pro install/startup (preserving `%APPDATA%\QR Hub\config.json` for migration).
* [x] Configured GitHub Releases auto-updater (`KingDomino/PostalPro`) with SHA-256 verification plus root CI & release GitHub Actions workflows.
* [x] Removed buggy 1-click carrier dropdown mouse hook (`WH_MOUSE_LL`) and redundant *Record & Print* HUD button (retaining `F4` and `Ctrl+Enter` shortcuts).
* [x] Ported mid-shipment floating Drop-Off launcher (`quick_dropoff.rs`) into Rust and fixed hover tooltip (`THintWindow`/`SysShadow`) hiding bug on customer lists.
* [x] Added one-time per-visit auto-check for *"Show only records for this customer"* on `TFormShipToFindMain`.
* [x] Added dedicated 3-tab **Postal Pro Settings** UI + `"Postal Pro Settings"` button on `TFormMainShip` → `"Other Activities"`.
* [x] Implemented end-to-end QR Hub → PostalMate Drop-Off automation: inject copied code, auto-switch non-1Z rows from `Auto-detect` to `UPS` via `TPopupDataList`, auto-dismiss `#32770` *"Confirm"*, `TFormOnlineError` (*"Online Transaction Incomplete"*), and UIA-verified `#32770` *"Error"* (*"UPS Access Point™ upload failed"*), and return cleanly to QR Hub.
* [x] Made QR Hub strictly ephemeral (`Esc` closes to Drop-Off, hidden from taskbar & `Alt+Tab` via `WS_EX_TOOLWINDOW`, click-off auto-close, race-free first-click reopen).

---

## 5. Future Roadmap

* [ ] Re-implement a reliable, non-intrusive 1-click carrier dropdown interaction (without buggy global `WH_MOUSE_LL` side effects).
* [ ] Route FedEx / USPS Label Broker QRs automatically into PostalMate's native `TFormDropOffQRCode` dialog when scanned in `TrackingEdit`.
* [ ] Additional PostalMate screen shortcuts (`TFormMainShip`, `TFormCustomerFindMain`, `TFormDimensionsPackageMain`, `TFormRateComparison`).
* [ ] Optional read-only Firebird (`PCS.FDB`) companion search and closed-loop verification.

---

## 6. Build & Test Reference

### Rust Unified App (`qr-hub/`)
```powershell
# Local Windows build with rustup (x86_64-pc-windows-gnullvm) + llvm-mingw
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"
cd qr-hub
cargo test
cargo build --release
# Deploy to dist\PostalPro.exe and %LOCALAPPDATA%\PostalPro\PostalPro.exe
```
Or run [`build.ps1`](build.ps1) from the repo root. GitHub Actions CI builds `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` release artifacts with `checksums.txt`.
