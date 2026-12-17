<img src="assets/icon.svg" width="64" height="64" alt="">

# PostalPro — PostalMate Drop-Off Turbo & QR Hub Integration

Lightweight, external Windows companion suite for **PostalMate (`PM_Win.exe`)** Drop-Off screens (`TFormDropOff`) and **QR Hub** (`qr-hub/`). No DLL injection, no modifications to PostalMate binaries.

See [SPEC.md](SPEC.md) for the complete architecture audit, verified Win32 findings, merged Rust QR Hub + PostalMate design, and Phase 2–4 roadmap.

- **Docked Drop-Off Overlay Bar (`WS_EX_NOACTIVATE`)**: Automatically attaches cleanly to PostalMate's Drop-Off footer without ever stealing focus from the tracking scan input. Automatically hides when you switch apps or when a PostalMate modal opens.
- **Mid-Shipment Quick Drop-Off Button (`WS_EX_NOACTIVATE`)**: Floating, draggable **Drop-Off** button docked in the empty left gray margin of active PostalMate shipping screens so you can record drop-offs without canceling an in-progress shipment.
- **Full Keyboard Shortcuts** (active only when PostalMate is focused):
  - `Ctrl+Enter` — **Record & Print Immediately** (auto-skips the email receipt prompt)
  - `Ctrl+Shift+Enter` — **Record + Email** (explicitly allows the email receipt prompt for that transaction)
  - `Ctrl+Q` — **Print QR code label**
  - `Ctrl+R` — **Toggle Yes/No Receipt** (keeps focus in the tracking box)
  - `Ctrl+D` — **Delete selected row**
  - `F2` or `Ctrl+L` — **Focus tracking number scan box**
  - `F4` — **Open carrier dropdown cleanly**
  - `Esc` — **Close Drop-Off screen** (only when no modal/dropdown is open)
  - `Ctrl+Shift+D` *(on PostalMate home screen or mid-shipment)* — **Jump straight into Drop-Off without canceling your current shipment**
- **Auto-Suppress Email Receipt Popup**: Watches via `SetWinEventHook` for PostalMate's email receipt dialog and automatically skips/prints it unless you pressed `Ctrl+Shift+Enter` or clicked **Record + Email**. Never auto-dismisses carrier errors, warnings, or QR prompts.
- **1-Click Carrier Dropdown Fix**: Works around Delphi `TDBGrid`'s multi-click picklist focus bug so clicking the carrier column opens the dropdown on a single click.

- **`qr-hub/`** — Merged native Rust application (`eframe`/`egui` + Win32 `windows 0.58`) combining QR Hub's 4" x 6" silent thermal QR printing with direct PostalMate Drop-Off injection, streaming return-QR interception, bidirectional `F3` toggling, `Receipt Options` (`TFormPMReceiptPrintConfirm`) auto-skip, 1-click `TDBGrid` Carrier dropdown fix, and docked `WS_EX_NOACTIVATE` HUD bar.
- **`src/` + `build.ps1`** — Standalone zero-dependency C# (.NET Framework 4.8) Drop-Off Turbo prototype (`PostalPro.exe`).
- **`SPEC.md`** — Full technical specification & future roadmap.

## Drop-Off Shortcuts (Active Only When PostalMate Is Focused)

- `F3` — Toggle between PostalMate and QR Hub (re-press `F3` in QR Hub to jump back to PostalMate)
- `Ctrl+Enter` — **Record & Print Immediately** (auto-skips `Receipt Options` email popup)
- `Ctrl+Shift+Enter` — **Record + Email** (explicitly shows `Receipt Options`)
- `Ctrl+Q` — **Print QR code label** (PostalMate native QR menu)
- `Ctrl+R` — **Toggle Yes/No Receipt** (keeps focus in the tracking box)
- `Ctrl+D` — **Delete selected row**
- `F2` or `Ctrl+L` — **Focus tracking number scan box**
- `F4` — **Open carrier dropdown on active row**
- `Esc` — **Close Drop-Off screen** (when no modal/dropdown is open)
- `Ctrl+Shift+D` *(on PostalMate main screen)* — **Jump straight into Drop-Off**
