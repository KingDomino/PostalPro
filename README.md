<img src="assets/icon.svg" width="64" height="64" alt="">

# Postal Pro — PostalMate Companion & QR Hub

Native Windows companion for **PostalMate (`PM_Win.exe`)** combining Drop-Off automation, built-in **QR Hub** (Amazon Return / Happy Return / UNPK / UPS `1Z` scanning + silent 4" × 6" thermal label printing), PMTools PIMMS Package Check Out automation, Windows system tray mode, and one-click SHA-256 verified **GitHub Releases** auto-updates.

No DLL injection, no modifications to PostalMate binaries, and zero external runtime dependencies.

## Features

- **Resilient PostalMate Tracking**: Timeout-safe Win32 queries (`SendMessageTimeoutW` + `IsHungAppWindow`), multi-PID active window discovery, and automatic keyboard/event hook recovery whenever PostalMate closes and re-opens.
- **Built-in QR Hub & Direct Injection**:
  - Auto-intercepts Amazon (`AFNLFBF|`, `AFNLF|`), Happy Returns (`HR|`), and `UNPK-` QR codes scanned directly inside PostalMate's Drop-Off scan box before PostalMate's 70-character limit truncates them.
  - Prints 4" × 6" thermal labels directly via Win32 GDI with zero print dialogs and injects the extracted RMA/tracking straight into PostalMate (with clipboard backup).
  - Press **`F3`** anywhere in PostalMate to open Postal Pro (QR Hub) for `1Z...` phone QRs, reprints, or settings — press **`F3`** again to jump straight back to PostalMate.
- **Windows System Tray Mode**: Starts quietly in the system tray and hides to tray when closed, keeping PostalMate shortcuts, overlays, and QR interception running uninterrupted. Right-click the tray icon for quick toggles, Settings, Updates, Diagnostic Log, or Exit.
- **Docked Drop-Off Overlay Bar (`WS_EX_NOACTIVATE`)**: Attaches cleanly to PostalMate's Drop-Off footer without stealing focus; hides automatically when switching apps or when a modal opens.
- **In-PostalMate Green Update Banner (`WS_EX_NOACTIVATE`)**: Whenever a newer GitHub Release is available, a compact green banner appears below the shipping buttons beside Settings on the PostalMate Home Screen (and across all PostalMate screens). Clicking it downloads, SHA-256 verifies, exits Postal Pro, swaps the binary, and relaunches it with a fresh Windows Administrator prompt.
- **Keyboard Shortcuts** (active only when PostalMate is focused):
  - `F3` — **Toggle Postal Pro (QR Hub) ↔ PostalMate**
  - `Ctrl+Enter` — **Record & Print Immediately** (auto-skips the Receipt Options email popup)
  - `Ctrl+Shift+Enter` — **Record + Email** (explicitly shows Receipt Options for that transaction)
  - `Ctrl+Q` — **PostalMate native Print QR code label**
  - `Ctrl+R` — **Toggle Print / No Receipt** (keeps focus in the tracking box)
  - `Ctrl+D` — **Delete selected row**
  - `F2` or `Ctrl+L` — **Focus tracking number scan box**
  - `F4` — **Open Carrier dropdown on active row**
  - `Esc` — **Close Drop-Off screen** (only when no modal/dropdown is open)
  - `Y` / `N` *(in Postal Pro prompt)* — **Confirm Customer Packed / Happy Return prompts**
- **GitHub Releases Auto-Updater**: Checks `KingDomino/PostalPro` GitHub Releases automatically, verifies SHA-256 against `checksums.txt`, atomically self-replaces `%LOCALAPPDATA%\PostalPro\PostalPro.exe`, restarts cleanly, and displays **"What's New?"** release notes.

## Build & Run

```powershell
powershell -ExecutionPolicy Bypass -File .\build.ps1
```

This runs the full Rust test suite and builds:

```text
dist\PostalPro.exe
```

### Command-Line Flags
- `--portable` — Run in place without self-installing to `%LOCALAPPDATA%\PostalPro\`.
- `--show` — Open the Postal Pro window immediately instead of starting hidden in the tray.
- `--install` — Force self-installation to `%LOCALAPPDATA%\PostalPro\` and refresh shortcuts.
- `--uninstall` (add `--quiet` to skip prompts) — Uninstall while preserving `%APPDATA%\PostalPro\config.json`.
