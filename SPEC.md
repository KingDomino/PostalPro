# PostalPro & QR Hub — PostalMate Integration Specification

> **Status:** Active Prototype / Working v1 (Drop-Off Screen + QR Hub Merge Verified Live)  
> **Target Environment:** Windows 10/11 (x64), PostalMate v14.8.2.5 (`PM_Win.exe`), CashMate (`Cashmate.exe`), PMTools v18.8.2102, Firebird 3.0.13 SuperServer  
> **Primary Merged Codebase:** `qr-hub/` (Rust + `eframe`/`egui` + Win32 `windows 0.58`)  
> **Reference Standalone Prototype:** `src/` + `build.ps1` (C# .NET Framework 4.8 WinForms/Win32)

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
Inspecting `C:\ProgramData\PC Synergy\PostalMate\Log\` confirms PostalMate executes live, authenticated retail-channel carrier APIs that tie directly to store commissions, manifests, and bookkeeping:
* **FedEx:** Onsite 2.0 drop-offs (`validateTenderedScanEvents`, `tenderedScanEvents`, `seEndOfDayReq`), Hold at Location (`halscanevents`), and FedEx QR label redemption (`ReqQRCode_FEDEX_EXPRESS`).
* **UPS:** ASO rates/shipments, Access Point / RPDO drop-offs, and pickup manifests.
* **USPS / DHL / Regional / Returns:** Endicia, USPS Label Broker QRs, DHL retail, Happy Returns (`HappyReturn_LoginReq` / `HappyReturn_Label`), and Annex Brands / PostalAnnex franchise batch reporting (`_ReqFREDBatch`).
* **Bookkeeping & Hardware:** CashMate POS tender, PAX EMV terminal (`POSLink.dll`), NTEP legal-for-trade scale lock, and QuickBooks sync.

### 1.3 Core Strategic Principle: Hybrid External Companion
* **Never** patch, hook internals, DLL-inject into, or decompile `PM_Win.exe` / `Cashmate.exe` (respecting `License.txt` Sections 3 & 5).
* **Never** write directly to PostalMate's transactional tables in `PCS.FDB`.
* **Do** build fast, external Win32 overlays, hotkeys, QR pipelines, and (future) read-only Firebird views that sit alongside PostalMate and automate repetitive counter flows cleanly.

---

## 2. Verified Live Win32 Map of PostalMate (`PM_Win.exe`)

### 2.1 Discovered Top-Level Delphi Forms
All forms run at **Standard (non-elevated)** Windows integrity level (no UAC needed for Win32 automation):
* `TFormMainShip` — Main shipping hub (`TBitBtn`: *"Drop-off with carrier label"*, *"Parcel or document"*, *"Quick Postage"*, *"Consolidate packages"*, *"P.O.S."*)
* `TFormDropOff` — Carrier Drop-Off screen (primary v1 target)
* `TFormPMReceiptPrintConfirm` — *"Receipt Options"* modal popup after clicking Record
* `TFormDropOffQRCode` — PostalMate's native *"Scan or enter QR code"* dialog (FedEx / USPS QRs)
* `TFrmWaitDialog` — Transient carrier-submission wait spinner
* **Future menu targets already enumerated in `PM_Win.exe`:**
  * `TFormCustomerFindMain`, `TFormShipToFindMain`
  * `TFormDimensionsPackageMain`, `TFormDimensionsObjectMain`, `TFormWeightMain`
  * `TFormRateComparison`, `TFormDeclaredValueMain`, `TFormPackageDetails`
  * `TFormAddonSelection`, `TFormInternationalCustoms`, `TFormStorePack`

### 2.2 Exact Verified Controls on `TFormDropOff`

| Role | Win32 Class | Caption / Parent | Measured Geometry (1680×1002) |
|---|---|---|---|
| Tracking input | `TEdit` | Parent `TGroupBox` *"Scan or enter tracking number"* | `(196, 220, 380×36)`, **`EM_GETLIMITTEXT = 70`** |
| Submit tracking | `TBitBtn` | `"OK"` | `(581, 220, 88×36)` |
| PostalMate native QR | `TBitBtn` | `"Print QR code label"` | `(674, 220, 262×36)` |
| Scanned packages table | `TDBGrid` | Child `TDBGridInplaceEdit` | `(196, 272, 740×359)` |
| Delete row | `TBitBtn` | `"Delete"` | `(196, 649, 158×68)` |
| No receipts toggle | `TCheckBox` | `"No receipts"` | `(194, 747, 240×29)` (supports `BM_GETCHECK` / `BM_CLICK`) |
| Footer bar | `TPanel` | Bottom action panel | `(147, 872, 1386×105)` — open left zone `x=159..930` hosts our HUD |
| Record batch | `TBitBtn` | `"Record"` | `(943, 881, 193×87)` |
| Close screen | `TBitBtn` | `"Close"` | `(1136, 881, 192×87)` |

### 2.3 Exact Verified `TDBGrid` Column Geometry (`740px` wide)
* **Header bottom border:** `y = 29`
* **Left row-indicator gutter:** `x = 0..35` (active row marked by solid black `►` triangle, e.g., row 1 peak at `y = 43`)
* **Column 1 — Tracking Number:** `x = 36..418` (`4.9% .. 56.5%`)
* **Column 2 — Carrier Dropdown:** `x = 419..629` (**`56.5% .. 85.5%`**, center `~71%`)
* **Column 3 — Charge / Status:** `x = 630..723` (`85.5% .. 97.7%`)
* **Vertical Scrollbar:** `x = 724..740`

### 2.4 Exact Verified `TFormPMReceiptPrintConfirm` ("Receipt Options")
* **Both `Printed` and `Emailed` are custom Delphi `TSSCheckBox` controls** (`Style = 0x54010000`) — standard Win32 `BM_GETCHECK` always returns `0`.
* **Both start checked by default** when the dialog opens (`PrintWindow` reveals solid black `✓` glyphs in `x = 4..26, y = 4..28`).
* Action button: `TBitBtn` `"OK"` (and `"Help"`).
* **Safe auto-dismiss protocol (verified live 4/4 in ~75 ms):**
  1. Capture both `TSSCheckBox` controls via `PrintWindow` + `GetDIBits` (works even if occluded).
  2. If `Emailed` is checked → send `WM_LBUTTONDOWN`/`WM_LBUTTONUP` (with tagged cursor-click fallback) to uncheck it.
  3. If `Printed` is unchecked → toggle it checked.
  4. **Hard verification gate:** Re-read both checkboxes and **only click `OK` if `Printed == true && Emailed == false`**. Otherwise abort safely and leave the dialog visible.

---

## 3. Merged Architecture: QR Hub + PostalMate Integration (`qr-hub/`)

Merging PostalPro into [KingDomino/Postal-Annex-QR-Hub](https://github.com/KingDomino/Postal-Annex-QR-Hub) unifies QR scanning, silent 4×6 Win32 GDI thermal printing, GitHub SHA-256 auto-updates, and PostalMate counter automation into a **single native Rust executable**.

### 3.1 Module Structure (`qr-hub/src/postalmate/`)
* **`mod.rs`** — Cross-platform `PostalMateHandle`, `PostalMateCommand`, `PostalMateEvent`, `PostalMateStatus`, `should_auto_intercept_in_postalmate()`, and `is_streaming_qr_prefix()`.
* **`bridge.rs`** — Pure Win32 (`windows = "0.58"`) PostalMate controller:
  * Process & control discovery (`CreateToolhelp32Snapshot`, `EnumWindows`, `EnumChildWindows`).
  * Direct tracking injection (`WM_SETTEXT` + `EN_CHANGE` + `PostMessageW(OK, BM_CLICK)`) — no clipboard clobbering.
  * `PrintWindow` + `GetDIBits` inspection for `TSSCheckBox` and `TDBGrid` active-row `►` triangle detection.
  * 1-click `TDBGrid` Carrier dropdown fixer + `F4` active-row Carrier column opener.
  * Verified `TFormPMReceiptPrintConfirm` auto-skip.
* **`hud.rs`** — Native Win32 GDI `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` overlay bar docked cleanly into `TFormDropOff`'s bottom-left footer (0% GPU/winit overhead, never steals focus, draggable, strict borrow-drop discipline before every `SetWindowPos`/`ShowWindow` to prevent `WndProc` re-entrancy).
* **`worker.rs`** — Dedicated Win32 message-pump thread hosting `WH_KEYBOARD_LL`, `WH_MOUSE_LL`, `SetWinEventHook(EVENT_SYSTEM_DIALOGSTART / EVENT_OBJECT_SHOW)`, 75 ms polling timer (matched against the OS-returned timer ID), and streaming QR prefix interceptor.

### 3.2 Implemented Counter Workflows & Shortcuts

#### Streaming Return-QR Interception (Inside PostalMate Drop-Off)
Because PostalMate's `TrackingEdit` has a hard 70-character limit (`EM_GETLIMITTEXT = 70`), Amazon QRs (80–150+ chars) would otherwise truncate and trigger *"Tracking number too long"*:
1. As the scanner types into `TrackingEdit`, `kb_hook_proc` mirrors printable characters (`ToUnicodeEx` with live `GetAsyncKeyState(VK_SHIFT)` + `GetKeyState(VK_CAPITAL)`).
2. As soon as the first 3–5 characters match **`AFNLF`**, **`UNPK-`**, or **`HR|`** (case-insensitive for Caps Lock inversion):
   * Immediately clears those 3–5 chars from `TrackingEdit` (`PostMessageW(EM_SETSEL)` + `PostMessageW(WM_CLEAR)`).
   * Swallows every remaining character and the trailing `Enter` in Rust until the full untruncated payload is captured.
3. Emits `InterceptedQrScan` → QR Hub prints the complete 4×6 thermal QR label (popping forward for **`Y`/`N`** confirmation on *Customer Packed* or *Happy Return*), then injects **only the clean extracted RMA / content** into `TrackingEdit` + clicks `OK`.
4. Regular pre-labeled carrier barcodes (FedEx, USPS, DHL, pre-labeled `1Z...` UPS) never match those prefixes and pass straight into PostalMate untouched.

#### Complete Keyboard Shortcut Reference

| Shortcut | Scope | Action |
|---|---|---|
| **`F3`** | PostalMate ↔ QR Hub | Bidirectional toggle: summons QR Hub (for `1Z...` phone QRs, reprints, settings) and re-pressing `F3` returns straight to PostalMate Drop-Off (focusing scan box) |
| **`Ctrl+Enter`** | `TFormDropOff` | Record & Print immediately (auto-skips `Receipt Options` email popup) |
| **`Ctrl+Shift+Enter`** | `TFormDropOff` | Record & explicitly show `Receipt Options` (for email receipts) |
| **`Ctrl+Q`** | `TFormDropOff` | Open PostalMate's native *"Print QR code label"* menu |
| **`Ctrl+R`** | `TFormDropOff` | Toggle *"No receipts"* checkbox (keeps scan box focused) |
| **`Ctrl+D`** | `TFormDropOff` | Delete selected drop-off row |
| **`F2`** / **`Ctrl+L`** | `TFormDropOff` | Focus tracking number scan box |
| **`F4`** | `TFormDropOff` | Jump directly to active row's **Carrier** column and open dropdown |
| **`Esc`** | `TFormDropOff` | Close Drop-Off screen (only when no modal/dropdown is open) |
| **`Ctrl+Shift+D`** | `TFormMainShip` | Jump straight from PostalMate main screen into Drop-Off |
| **`Y`** / **`N`** | QR Hub Prompt | Fast keyboard confirmation on *Customer Packed* / *Happy Return* prompts |

#### Settings (`%APPDATA%\QR Hub\config.json` → `postalmate` section)
All toggles live under **Settings → POSTALMATE INTEGRATION** with `#[serde(default)]` backward compatibility:
* `enabled`, `show_dropoff_hud`, `auto_skip_email_receipt`, `fix_carrier_dropdown`, `auto_inject_dropoff`, `intercept_qr_in_postalmate`, `return_focus_after_scan`, `hud_offset_x`, `hud_offset_y`, `carrier_col_start` (`0.565`), `carrier_col_end` (`0.855`).

---

## 4. Roadmap — What We Discussed & Future Phases

### Phase 2: Polish & Hardening on Drop-Off + QR Hub
* [ ] Live-verify direct `WM_SETTEXT` + `OK` injection and streaming Amazon QR capture end-to-end with real 2D scanner hardware (including Caps Lock on/off, `AFNLFBF`, `AFNLF`, `HR|`, `UNPK-`, and `F3` → `1Z...`).
* [ ] Auto-select Carrier in `TDBGrid` after injecting known QR routes (e.g., `HR|` → UPS per QR Hub's warning badge; `AFNLFBF`/`AFNLF` → configured store carrier) or auto-open the Carrier picker when PostalMate sets `Auto-Detect`.
* [ ] Route FedEx / USPS Label Broker QRs automatically into PostalMate's native `TFormDropOffQRCode` dialog when scanned in `TrackingEdit`.
* [ ] Add optional tray minimize / run-in-background mode for QR Hub so closing the window keeps PostalMate integration active until explicitly exited.
* [ ] Upstream or sync clean PR/release workflow with GitHub Actions (`x86_64-pc-windows-msvc` + `aarch64-pc-windows-msvc`).

### Phase 3: Expanding Into Other PostalMate Menus (`screens/` Registry)
Refactor `src/postalmate/` into per-form screen handlers as we expand beyond Drop-Off:
* [ ] **`TFormMainShip`:** Keyboard-driven launch bar (`Ctrl+1..5` for Ship/Mail, Drop-Off, Quick Postage, Receive/Hold, P.O.S.).
* [ ] **`TFormCustomerFindMain` & `TFormShipToFindMain`:** Fast keyboard shortcuts and instant fuzzy lookup companion overlay.
* [ ] **`TFormDimensionsPackageMain` / `TFormRateComparison`:** Preset box-dimension hotkeys (common store box sizes) to skip repetitive typing.

### Phase 4: Read-Only Firebird (`PCS.FDB`) Companion Acceleration (Optional)
* [ ] Authorized **read-only** connection to local/LAN Firebird 3.0.13 (`localhost:3050`, alias `PCS`, `READ COMMITTED` MVCC snapshots — never blocking PostalMate writers, zero direct writes).
* [ ] Sub-50 ms global search across customers, Ship-To addresses, mailboxes (PMBs), tracking history, and drop-off receipt reprints.
* [ ] Closed-loop drop-off verification (confirming scanned tracking numbers committed to `PCS.FDB`) and custom SMS/email/receipt templates.

---

## 5. Build & Test Reference

### Rust Merged App (`qr-hub/`)
```powershell
# Local Windows build with rustup (x86_64-pc-windows-gnullvm) + portable llvm-mingw
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:LOCALAPPDATA\llvm-mingw\bin;$env:PATH"
cd qr-hub
cargo test
cargo build --release
# Output: qr-hub\target\release\QR-Hub.exe (run with --portable to test without installing)
```
*(GitHub Actions CI continues targeting `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` seamlessly.)*

### Legacy Standalone C# Prototype (`src/` + `build.ps1`)
```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1
# Output: dist\PostalPro.exe
```
