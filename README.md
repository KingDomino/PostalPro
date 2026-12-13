<img src="assets/icon.svg" width="64" height="64" alt="">

# PostalPro — PostalMate Drop-Off Turbo & QR Hub Integration

Lightweight, external Windows companion suite for **PostalMate (`PM_Win.exe`)** Drop-Off screens (`TFormDropOff`) and **QR Hub** (`qr-hub/`). No DLL injection, no modifications to PostalMate binaries.

See [SPEC.md](SPEC.md) for the complete architecture audit, verified Win32 findings, merged Rust QR Hub + PostalMate design, and Phase 2–4 roadmap.

## Contents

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
