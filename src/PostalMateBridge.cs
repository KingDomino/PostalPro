using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Automation;

namespace PostalPro
{
    internal sealed class DropOffControls
    {
        public uint ProcessId;
        public IntPtr DropOffWindow;
        public IntPtr MainShipWindow;
        public bool IsMainShipVisible;
        public uint MainDropOffMenuId;
        public IntPtr ActiveShipWindow;
        public IntPtr ActiveShipContentPanel;
        public IntPtr TrackingEdit;
        public IntPtr OkButton;
        public IntPtr QrButton;
        public IntPtr Grid;
        public IntPtr DeleteButton;
        public IntPtr NoReceiptsCheckBox;
        public IntPtr RecordButton;
        public IntPtr CloseButton;
        public IntPtr HelpButton;
        public IntPtr FooterPanel;
        public IntPtr MainDropOffButton;

        public bool IsDropOffOpen
        {
            get
            {
                return DropOffWindow != IntPtr.Zero &&
                       NativeMethods.IsWindow(DropOffWindow) &&
                       NativeMethods.IsWindowVisible(DropOffWindow);
            }
        }

        public bool IsShippingScreenOpen
        {
            get
            {
                return ActiveShipWindow != IntPtr.Zero &&
                       NativeMethods.IsWindow(ActiveShipWindow) &&
                       NativeMethods.IsWindowVisible(ActiveShipWindow);
            }
        }

        public bool CanOpenDropOffMidShipment
        {
            get
            {
                return !IsDropOffOpen &&
                       !IsMainShipVisible &&
                       IsShippingScreenOpen &&
                       NativeMethods.IsWindowEnabled(ActiveShipWindow) &&
                       MainShipWindow != IntPtr.Zero &&
                       NativeMethods.IsWindow(MainShipWindow) &&
                       NativeMethods.IsWindowEnabled(MainShipWindow) &&
                       MainDropOffMenuId != 0;
            }
        }

        public bool IsRecordEnabled
        {
            get
            {
                return RecordButton != IntPtr.Zero &&
                       NativeMethods.IsWindow(RecordButton) &&
                       NativeMethods.IsWindowEnabled(RecordButton);
            }
        }

        public bool IsDeleteEnabled
        {
            get
            {
                return DeleteButton != IntPtr.Zero &&
                       NativeMethods.IsWindow(DeleteButton) &&
                       NativeMethods.IsWindowEnabled(DeleteButton);
            }
        }

        public bool IsNoReceiptsChecked
        {
            get
            {
                if (NoReceiptsCheckBox == IntPtr.Zero || !NativeMethods.IsWindow(NoReceiptsCheckBox))
                    return false;
                int state = NativeMethods.SendMessage(
                    NoReceiptsCheckBox, NativeMethods.BM_GETCHECK, IntPtr.Zero, IntPtr.Zero).ToInt32();
                return state == NativeMethods.BST_CHECKED;
            }
        }
    }

    internal sealed class PostalMateBridge
    {
        public static readonly IntPtr SyntheticTag = new IntPtr(0x5050524F); // "PPRO"

        private readonly AppSettings _settings;
        private readonly HashSet<IntPtr> _loggedDialogs = new HashSet<IntPtr>();
        private readonly HashSet<IntPtr> _dismissedDialogs = new HashSet<IntPtr>();
        private DateTime _allowEmailPopupUntil = DateTime.MinValue;
        private DateTime _recentDropOffUntil = DateTime.MinValue;
        private int _dropdownBusy = 0;

        public event Action<string> StatusChanged;

        public DropOffControls Current { get; private set; }

        public PostalMateBridge(AppSettings settings)
        {
            _settings = settings;
            Current = new DropOffControls();
        }

        private void EmitStatus(string text)
        {
            var handler = StatusChanged;
            if (handler != null) handler(text);
        }

        public DropOffControls Refresh()
        {
            var c = new DropOffControls();
            uint pmPid = FindPostalMatePid();
            c.ProcessId = pmPid;
            if (pmPid == 0)
            {
                Current = c;
                return c;
            }

            NativeMethods.EnumWindows((hWnd, lParam) =>
            {
                uint pid;
                NativeMethods.GetWindowThreadProcessId(hWnd, out pid);
                if (pid != pmPid) return true;

                string cls = NativeMethods.GetClassNameText(hWnd);
                if (cls == "TFormDropOff" && NativeMethods.IsWindowVisible(hWnd))
                {
                    c.DropOffWindow = hWnd;
                }
                else if (cls == "TFormMainShip")
                {
                    c.MainShipWindow = hWnd;
                    c.IsMainShipVisible = NativeMethods.IsWindowVisible(hWnd);
                }
                else if (c.ActiveShipWindow == IntPtr.Zero &&
                         NativeMethods.IsWindowVisible(hWnd) &&
                         cls.StartsWith("TForm", StringComparison.Ordinal) &&
                         !IsIgnoredAuxiliaryWindowClass(cls) &&
                         NativeMethods.GetMenu(hWnd) != IntPtr.Zero)
                {
                    c.ActiveShipWindow = hWnd;
                }
                return true;
            }, IntPtr.Zero);

            if (c.DropOffWindow != IntPtr.Zero)
            {
                _recentDropOffUntil = DateTime.UtcNow.AddSeconds(10);
                PopulateDropOffChildren(c);
            }

            if (c.MainShipWindow != IntPtr.Zero)
            {
                c.MainDropOffMenuId = FindDropOffMenuCommandId(c.MainShipWindow);
                if (c.IsMainShipVisible && c.DropOffWindow == IntPtr.Zero)
                {
                    PopulateMainShipDropOffButton(c);
                }
            }

            if (c.DropOffWindow == IntPtr.Zero && c.ActiveShipWindow != IntPtr.Zero)
            {
                PopulateActiveShipContentPanel(c);
            }

            // Prune closed dialogs from tracking sets
            _loggedDialogs.RemoveWhere(h => !NativeMethods.IsWindow(h));
            _dismissedDialogs.RemoveWhere(h => !NativeMethods.IsWindow(h));

            Current = c;
            return c;
        }

        private static uint FindPostalMatePid()
        {
            try
            {
                var procs = Process.GetProcessesByName("PM_Win");
                if (procs != null && procs.Length > 0)
                {
                    uint pid = (uint)procs[0].Id;
                    foreach (var p in procs) p.Dispose();
                    return pid;
                }
            }
            catch
            {
            }
            return 0;
        }

        private static void PopulateMainShipDropOffButton(DropOffControls c)
        {
            NativeMethods.EnumChildWindows(c.MainShipWindow, (hWnd, lParam) =>
            {
                if (!NativeMethods.IsWindowVisible(hWnd)) return true;
                string cls = NativeMethods.GetClassNameText(hWnd);
                if (cls == "TBitBtn")
                {
                    string txt = NormalizeCaption(NativeMethods.GetWindowCaption(hWnd));
                    if (txt.IndexOf("drop-off", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        c.MainDropOffButton = hWnd;
                        return false;
                    }
                }
                return true;
            }, IntPtr.Zero);
        }

        private static uint FindDropOffMenuCommandId(IntPtr mainShipWindow)
        {
            IntPtr hMenu = NativeMethods.GetMenu(mainShipWindow);
            if (hMenu == IntPtr.Zero) return 0;

            IntPtr fileSub = FindSubMenuByCaption(hMenu, "File");
            if (fileSub == IntPtr.Zero) return 0;

            IntPtr newShipSub = FindSubMenuByCaption(fileSub, "New Shipment");
            if (newShipSub == IntPtr.Zero) return 0;

            int count = NativeMethods.GetMenuItemCount(newShipSub);
            for (int i = 0; i < count; i++)
            {
                string cap = GetMenuItemCaption(newShipSub, i);
                if (cap.Equals("Drop-Off", StringComparison.OrdinalIgnoreCase) ||
                    cap.Equals("Drop Off", StringComparison.OrdinalIgnoreCase))
                {
                    uint id = NativeMethods.GetMenuItemID(newShipSub, i);
                    if (id != 0 && id != uint.MaxValue) return id;
                }
            }
            return 0;
        }

        private static IntPtr FindSubMenuByCaption(IntPtr hMenu, string targetCaption)
        {
            int count = NativeMethods.GetMenuItemCount(hMenu);
            for (int i = 0; i < count; i++)
            {
                string cap = GetMenuItemCaption(hMenu, i);
                if (cap.Equals(targetCaption, StringComparison.OrdinalIgnoreCase))
                {
                    return NativeMethods.GetSubMenu(hMenu, i);
                }
            }
            return IntPtr.Zero;
        }

        private static string GetMenuItemCaption(IntPtr hMenu, int pos)
        {
            var sb = new StringBuilder(256);
            int len = NativeMethods.GetMenuString(hMenu, (uint)pos, sb, sb.Capacity, NativeMethods.MF_BYPOSITION);
            if (len <= 0) return string.Empty;
            return NormalizeCaption(sb.ToString());
        }

        private static void PopulateActiveShipContentPanel(DropOffControls c)
        {
            NativeMethods.RECT formRect;
            if (!NativeMethods.GetWindowRect(c.ActiveShipWindow, out formRect)) return;

            IntPtr bestPanel = IntPtr.Zero;
            long bestArea = 0;

            NativeMethods.EnumChildWindows(c.ActiveShipWindow, (hWnd, lParam) =>
            {
                if (NativeMethods.GetParent(hWnd) != c.ActiveShipWindow) return true;
                if (!NativeMethods.IsWindowVisible(hWnd)) return true;
                if (NativeMethods.GetClassNameText(hWnd) != "TPanel") return true;

                NativeMethods.RECT r;
                if (!NativeMethods.GetWindowRect(hWnd, out r)) return true;
                long area = (long)r.Width * (long)r.Height;
                if (r.Width > 400 && r.Height > 400 && area > bestArea)
                {
                    bestArea = area;
                    bestPanel = hWnd;
                }
                return true;
            }, IntPtr.Zero);

            c.ActiveShipContentPanel = bestPanel;
        }

        private static void PopulateDropOffChildren(DropOffControls c)
        {
            NativeMethods.EnumChildWindows(c.DropOffWindow, (hWnd, lParam) =>
            {
                string cls = NativeMethods.GetClassNameText(hWnd);
                string txt = NormalizeCaption(NativeMethods.GetWindowCaption(hWnd));
                IntPtr parent = NativeMethods.GetParent(hWnd);
                string parentTxt = NormalizeCaption(NativeMethods.GetWindowCaption(parent));

                if (cls == "TBitBtn")
                {
                    if (txt.Equals("Record", StringComparison.OrdinalIgnoreCase))
                    {
                        c.RecordButton = hWnd;
                        c.FooterPanel = parent;
                    }
                    else if (txt.Equals("Close", StringComparison.OrdinalIgnoreCase))
                    {
                        c.CloseButton = hWnd;
                    }
                    else if (txt.Equals("Help", StringComparison.OrdinalIgnoreCase))
                    {
                        c.HelpButton = hWnd;
                    }
                    else if (txt.Equals("Delete", StringComparison.OrdinalIgnoreCase))
                    {
                        c.DeleteButton = hWnd;
                    }
                    else if (txt.Equals("OK", StringComparison.OrdinalIgnoreCase))
                    {
                        c.OkButton = hWnd;
                    }
                    else if (txt.IndexOf("Print QR", StringComparison.OrdinalIgnoreCase) >= 0 ||
                             txt.IndexOf("QR code", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        c.QrButton = hWnd;
                    }
                }
                else if (cls == "TCheckBox")
                {
                    if (txt.IndexOf("No receipt", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        c.NoReceiptsCheckBox = hWnd;
                    }
                }
                else if (cls == "TDBGrid")
                {
                    c.Grid = hWnd;
                }
                else if (cls == "TEdit" && NativeMethods.IsWindowVisible(hWnd))
                {
                    if (parentTxt.IndexOf("tracking", StringComparison.OrdinalIgnoreCase) >= 0 ||
                        parentTxt.IndexOf("Scan", StringComparison.OrdinalIgnoreCase) >= 0)
                    {
                        c.TrackingEdit = hWnd;
                    }
                }
                return true;
            }, IntPtr.Zero);
        }

        public bool IsPostalMateForeground(IntPtr hudHandle, IntPtr extraOverlayHandle)
        {
            IntPtr fg = NativeMethods.GetForegroundWindow();
            if (fg == IntPtr.Zero) return false;
            if (fg == hudHandle) return true;
            if (extraOverlayHandle != IntPtr.Zero && fg == extraOverlayHandle) return true;
            if (Current.ProcessId == 0) return false;

            uint fgPid;
            NativeMethods.GetWindowThreadProcessId(fg, out fgPid);
            return fgPid == Current.ProcessId;
        }

        public bool IsPostalMateForeground(IntPtr hudHandle)
        {
            return IsPostalMateForeground(hudHandle, IntPtr.Zero);
        }

        public bool IsDropOffActiveOrOwnedForeground(IntPtr hudHandle)
        {
            if (!Current.IsDropOffOpen) return false;
            return IsPostalMateForeground(hudHandle);
        }

        public bool HasOpenModalOverDropOff()
        {
            if (!Current.IsDropOffOpen) return false;
            // When Delphi opens a modal dialog over TFormDropOff, TFormDropOff becomes disabled.
            if (!NativeMethods.IsWindowEnabled(Current.DropOffWindow)) return true;

            bool found = false;
            uint pmPid = Current.ProcessId;
            // EnumWindows walks top-to-bottom in Z-order; anything below DropOffWindow is behind it
            // (for example, TFormRateComparison when Drop-Off was opened mid-shipment).
            NativeMethods.EnumWindows((hWnd, lParam) =>
            {
                if (hWnd == Current.DropOffWindow) return false;
                if (hWnd == Current.MainShipWindow || hWnd == Current.ActiveShipWindow) return true;
                if (!NativeMethods.IsWindowVisible(hWnd)) return true;
                if (!NativeMethods.IsWindowEnabled(hWnd)) return true;
                uint pid;
                NativeMethods.GetWindowThreadProcessId(hWnd, out pid);
                if (pid != pmPid) return true;
                string cls = NativeMethods.GetClassNameText(hWnd);
                if (IsIgnoredAuxiliaryWindowClass(cls)) return true;
                found = true;
                return false;
            }, IntPtr.Zero);
            return found;
        }

        public bool HasOpenModalOverShippingScreen()
        {
            if (!Current.IsShippingScreenOpen) return false;
            if (!NativeMethods.IsWindowEnabled(Current.ActiveShipWindow)) return true;

            bool found = false;
            uint pmPid = Current.ProcessId;
            NativeMethods.EnumWindows((hWnd, lParam) =>
            {
                if (hWnd == Current.ActiveShipWindow) return false;
                if (hWnd == Current.MainShipWindow) return true;
                if (!NativeMethods.IsWindowVisible(hWnd)) return true;
                if (!NativeMethods.IsWindowEnabled(hWnd)) return true;
                uint pid;
                NativeMethods.GetWindowThreadProcessId(hWnd, out pid);
                if (pid != pmPid) return true;
                string cls = NativeMethods.GetClassNameText(hWnd);
                if (IsIgnoredAuxiliaryWindowClass(cls)) return true;
                found = true;
                return false;
            }, IntPtr.Zero);
            return found;
        }

        public void AllowNextEmailPopup()
        {
            _allowEmailPopupUntil = DateTime.UtcNow.AddSeconds(15);
        }

        public bool TriggerRecord(bool requestEmailPopup)
        {
            var c = Refresh();
            if (!c.IsDropOffOpen)
            {
                EmitStatus("Drop-Off screen is not open");
                return false;
            }
            if (!c.IsRecordEnabled)
            {
                EmitStatus("Nothing to record yet (scan a package first)");
                return false;
            }

            if (requestEmailPopup)
            {
                _allowEmailPopupUntil = DateTime.UtcNow.AddSeconds(15);
                EmitStatus("Recording (Email prompt enabled)...");
                DiagnosticLogger.Info("TriggerRecord: user explicitly requested Email popup");
            }
            else
            {
                _allowEmailPopupUntil = DateTime.MinValue;
                EmitStatus(c.IsNoReceiptsChecked
                    ? "Recording (No receipt)..."
                    : "Recording & printing immediately...");
                DiagnosticLogger.Info("TriggerRecord: fast record (auto-skip email active=" + _settings.AutoSkipEmailReceipt + ")");
            }

            NativeMethods.PostMessage(c.RecordButton, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            return true;
        }

        public bool TriggerQrCode()
        {
            var c = Refresh();
            if (!c.IsDropOffOpen || c.QrButton == IntPtr.Zero)
            {
                EmitStatus("QR button not available");
                return false;
            }
            if (!NativeMethods.IsWindowEnabled(c.QrButton))
            {
                EmitStatus("QR button is currently disabled");
                return false;
            }
            EmitStatus("Opening Print QR Code menu...");
            NativeMethods.PostMessage(c.QrButton, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            return true;
        }

        public bool ToggleNoReceipts()
        {
            var c = Refresh();
            if (!c.IsDropOffOpen || c.NoReceiptsCheckBox == IntPtr.Zero)
            {
                EmitStatus("No receipts checkbox not found");
                return false;
            }
            bool wasChecked = c.IsNoReceiptsChecked;
            NativeMethods.PostMessage(c.NoReceiptsCheckBox, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            EmitStatus(wasChecked ? "Receipt mode: PRINT" : "Receipt mode: NO RECEIPT");

            // Keep scanner input ready after toggling checkbox
            Task.Delay(60).ContinueWith(_ => FocusTrackingInput());
            return true;
        }

        public bool TriggerDelete()
        {
            var c = Refresh();
            if (!c.IsDropOffOpen || !c.IsDeleteEnabled)
            {
                EmitStatus("No item selected to delete");
                return false;
            }
            EmitStatus("Deleting selected item...");
            NativeMethods.PostMessage(c.DeleteButton, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            Task.Delay(120).ContinueWith(_ => FocusTrackingInput());
            return true;
        }

        public bool TriggerClose()
        {
            var c = Refresh();
            if (!c.IsDropOffOpen || c.CloseButton == IntPtr.Zero) return false;
            if (HasOpenModalOverDropOff()) return false;
            EmitStatus("Closing Drop-Off screen...");
            NativeMethods.PostMessage(c.CloseButton, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
            return true;
        }

        public bool OpenDropOff()
        {
            var c = Refresh();
            if (c.IsDropOffOpen)
            {
                FocusTrackingInput();
                return true;
            }

            if (c.IsMainShipVisible && c.MainShipWindow != IntPtr.Zero)
            {
                if (!NativeMethods.IsWindowEnabled(c.MainShipWindow)) return false;

                if (c.MainDropOffButton != IntPtr.Zero && NativeMethods.IsWindowEnabled(c.MainDropOffButton))
                {
                    EmitStatus("Opening Drop-Off screen...");
                    DiagnosticLogger.Info("OpenDropOff: clicking MainDropOffButton on TFormMainShip");
                    NativeMethods.PostMessage(c.MainDropOffButton, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
                    FocusDropOffWhenReadyAsync();
                    return true;
                }
                if (c.MainDropOffMenuId != 0)
                {
                    EmitStatus("Opening Drop-Off screen...");
                    DiagnosticLogger.Info("OpenDropOff: firing WM_COMMAND id=" + c.MainDropOffMenuId + " on visible TFormMainShip");
                    NativeMethods.PostMessage(c.MainShipWindow, NativeMethods.WM_COMMAND, (IntPtr)c.MainDropOffMenuId, IntPtr.Zero);
                    FocusDropOffWhenReadyAsync();
                    return true;
                }
                return false;
            }

            if (c.CanOpenDropOffMidShipment && !HasOpenModalOverShippingScreen())
            {
                string shipCls = NativeMethods.GetClassNameText(c.ActiveShipWindow);
                EmitStatus("Opening Drop-Off (mid-shipment)...");
                DiagnosticLogger.Info(string.Format(
                    "OpenDropOff: triggering mid-shipment Drop-Off over {0} via TFormMainShip WM_COMMAND id={1}",
                    shipCls, c.MainDropOffMenuId));
                NativeMethods.PostMessage(c.MainShipWindow, NativeMethods.WM_COMMAND, (IntPtr)c.MainDropOffMenuId, IntPtr.Zero);
                FocusDropOffWhenReadyAsync();
                return true;
            }

            return false;
        }

        private void FocusDropOffWhenReadyAsync()
        {
            Task.Run(() =>
            {
                for (int i = 0; i < 60; i++)
                {
                    Thread.Sleep(50);
                    var c = Current;
                    if (c.IsDropOffOpen &&
                        c.TrackingEdit != IntPtr.Zero &&
                        NativeMethods.IsWindow(c.TrackingEdit) &&
                        NativeMethods.IsWindowEnabled(c.DropOffWindow))
                    {
                        NativeMethods.FocusControl(c.DropOffWindow, c.TrackingEdit);
                        return;
                    }
                }
            });
        }

        public bool FocusTrackingInput()
        {
            var c = Current;
            if (!c.IsDropOffOpen || c.TrackingEdit == IntPtr.Zero || !NativeMethods.IsWindow(c.TrackingEdit))
                return false;
            if (!NativeMethods.IsWindowEnabled(c.DropOffWindow)) return false;

            NativeMethods.FocusControl(c.DropOffWindow, c.TrackingEdit);
            NativeMethods.PostMessage(c.TrackingEdit, NativeMethods.EM_SETSEL, IntPtr.Zero, new IntPtr(-1));
            EmitStatus("Ready — scan box focused");
            return true;
        }

        /// <summary>
        /// Works around Delphi TDBGrid's infamous multi-click picklist focus bug.
        /// Can be triggered either automatically on a single click in the Carrier column
        /// or explicitly via F4 / the HUD "Carrier Menu" button.
        /// </summary>
        public void TriggerCarrierDropdownFix(bool fromMouseClick, int clickX, int clickY)
        {
            if (Interlocked.Exchange(ref _dropdownBusy, 1) != 0) return;

            Task.Run(() =>
            {
                try
                {
                    var c = Current;
                    if (!c.IsDropOffOpen || c.Grid == IntPtr.Zero || !NativeMethods.IsWindow(c.Grid)) return;
                    if (!NativeMethods.IsWindowEnabled(c.DropOffWindow)) return;

                    if (fromMouseClick)
                    {
                        // Give Delphi 45ms to process the user's real click first
                        Thread.Sleep(45);
                        if (IsGridPopupDropdownOpen(c.ProcessId))
                        {
                            // Opened cleanly on the first click — nothing needed!
                            return;
                        }

                        // Check if Delphi spawned/focused a TDBGrid inplace editor child
                        IntPtr inplace = FindGridInplaceEditor(c.Grid);
                        if (inplace == IntPtr.Zero)
                        {
                            // Click #1 only selected the row/cell without entering edit mode.
                            // Send one tagged click at the exact same spot to enter edit mode.
                            SendTaggedClick(clickX, clickY);
                            Thread.Sleep(40);
                            if (IsGridPopupDropdownOpen(c.ProcessId))
                            {
                                EmitStatus("Carrier dropdown opened (1-click fix)");
                                return;
                            }
                            inplace = FindGridInplaceEditor(c.Grid);
                        }

                        // Now try Delphi's native picklist accelerator (Alt+Down)
                        SendTaggedAltKey((ushort)NativeMethods.VK_DOWN, true);
                        Thread.Sleep(40);
                        if (IsGridPopupDropdownOpen(c.ProcessId))
                        {
                            EmitStatus("Carrier dropdown opened (1-click fix)");
                            return;
                        }

                        // Final fallback: click the right-edge dropdown arrow of the inplace edit box
                        if (inplace != IntPtr.Zero && NativeMethods.IsWindowVisible(inplace))
                        {
                            NativeMethods.RECT ir;
                            if (NativeMethods.GetWindowRect(inplace, out ir) && ir.Width > 16)
                            {
                                SendTaggedClick(ir.Right - 9, (ir.Top + ir.Bottom) / 2);
                                Thread.Sleep(40);
                                if (IsGridPopupDropdownOpen(c.ProcessId))
                                {
                                    EmitStatus("Carrier dropdown opened (arrow assist)");
                                }
                            }
                        }
                    }
                    else
                    {
                        // Keyboard / HUD button triggered (F4 or "Carrier Menu"):
                        // Target the exact Carrier column of the currently active row in TDBGrid
                        // (never Column 0 Tracking Number or the top TrackingEdit box!).
                        if (!c.IsRecordEnabled)
                        {
                            EmitStatus("Scan a package first to pick carrier");
                            return;
                        }

                        NativeMethods.RECT gridRect;
                        if (!NativeMethods.GetWindowRect(c.Grid, out gridRect) || gridRect.Width < 100)
                            return;

                        if (IsGridPopupDropdownOpen(c.ProcessId)) return;

                        int activeRowRelY = FindActiveGridRowRelY(c.Grid, gridRect);
                        int carrierX = gridRect.Left + (int)(gridRect.Width * ((_settings.CarrierColumnStartRatio + _settings.CarrierColumnEndRatio) * 0.5));
                        int carrierY = gridRect.Top + activeRowRelY;

                        NativeMethods.POINT prevCursor;
                        NativeMethods.GetCursorPos(out prevCursor);
                        try
                        {
                            // Click 1: Moves Delphi's ActiveControl to TDBGrid AND selects the Carrier cell on the active row
                            SendTaggedClick(carrierX, carrierY);
                            Thread.Sleep(45);
                            if (IsGridPopupDropdownOpen(c.ProcessId))
                            {
                                EmitStatus("Carrier dropdown opened");
                                return;
                            }

                            // Verify if TDBGridInplaceEdit is open in the Carrier column; if not, click once more to enter edit mode
                            IntPtr inplace = FindGridInplaceEditor(c.Grid);
                            if (inplace == IntPtr.Zero || !IsInplaceInCarrierColumn(inplace, gridRect))
                            {
                                SendTaggedClick(carrierX, carrierY);
                                Thread.Sleep(45);
                                if (IsGridPopupDropdownOpen(c.ProcessId))
                                {
                                    EmitStatus("Carrier dropdown opened");
                                    return;
                                }
                                inplace = FindGridInplaceEditor(c.Grid);
                            }

                            // Trigger Delphi's native picklist open (Alt+Down)
                            SendTaggedAltKey((ushort)NativeMethods.VK_DOWN, true);
                            Thread.Sleep(45);

                            if (!IsGridPopupDropdownOpen(c.ProcessId) &&
                                inplace != IntPtr.Zero && NativeMethods.IsWindowVisible(inplace) &&
                                IsInplaceInCarrierColumn(inplace, gridRect))
                            {
                                NativeMethods.RECT ir;
                                if (NativeMethods.GetWindowRect(inplace, out ir) && ir.Width > 16)
                                {
                                    SendTaggedClick(ir.Right - 9, (ir.Top + ir.Bottom) / 2);
                                    Thread.Sleep(40);
                                }
                            }
                            EmitStatus("Carrier dropdown opened");
                        }
                        finally
                        {
                            NativeMethods.SetCursorPos(prevCursor.X, prevCursor.Y);
                        }
                    }
                }
                catch (Exception ex)
                {
                    DiagnosticLogger.Error("TriggerCarrierDropdownFix failed", ex);
                }
                finally
                {
                    Interlocked.Exchange(ref _dropdownBusy, 0);
                }
            });
        }

        public bool IsPointInGridCarrierZone(int screenX, int screenY)
        {
            var c = Current;
            if (!c.IsDropOffOpen || c.Grid == IntPtr.Zero || !NativeMethods.IsWindowVisible(c.Grid))
                return false;
            if (!NativeMethods.IsWindowEnabled(c.DropOffWindow)) return false;

            NativeMethods.RECT r;
            if (!NativeMethods.GetWindowRect(c.Grid, out r)) return false;
            if (!r.Contains(screenX, screenY)) return false;

            // Ignore column header band (~30px) and vertical scrollbar (~18px on right)
            if (screenY < r.Top + 30) return false;
            if (screenX > r.Right - 18) return false;

            // Check if click falls in the measured Carrier column horizontal band (x=56.5%..85.5%)
            int startX = r.Left + (int)(r.Width * _settings.CarrierColumnStartRatio);
            int endX = r.Left + (int)(r.Width * _settings.CarrierColumnEndRatio);
            if (screenX < startX || screenX > endX) return false;

            return true;
        }

        private bool IsInplaceInCarrierColumn(IntPtr inplaceHwnd, NativeMethods.RECT gridRect)
        {
            NativeMethods.RECT ir;
            if (!NativeMethods.GetWindowRect(inplaceHwnd, out ir)) return false;
            int centerX = (ir.Left + ir.Right) / 2;
            int startX = gridRect.Left + (int)(gridRect.Width * (_settings.CarrierColumnStartRatio - 0.04));
            int endX = gridRect.Left + (int)(gridRect.Width * (_settings.CarrierColumnEndRatio + 0.04));
            return centerX >= startX && centerX <= endX;
        }

        /// <summary>
        /// Locates the exact vertical center of the currently selected row in TDBGrid by scanning
        /// the left indicator gutter (x=2..33) for Delphi's black active-row triangle.
        /// </summary>
        private static int FindActiveGridRowRelY(IntPtr gridHwnd, NativeMethods.RECT gridRect)
        {
            const int fallbackRow1Y = 43;
            try
            {
                int w = Math.Min(40, gridRect.Width);
                int h = gridRect.Height;
                if (w < 30 || h < 50) return fallbackRow1Y;

                using (var bmp = new Bitmap(gridRect.Width, h))
                {
                    using (var g = Graphics.FromImage(bmp))
                    {
                        IntPtr hdc = g.GetHdc();
                        try
                        {
                            NativeMethods.PrintWindow(gridHwnd, hdc, 0);
                        }
                        finally
                        {
                            g.ReleaseHdc(hdc);
                        }
                    }

                    int bestY = -1;
                    int bestDark = 0;
                    int maxY = Math.Min(h - 4, 340);
                    for (int y = 32; y < maxY; y++)
                    {
                        int dark = 0;
                        for (int x = 3; x < 33; x++)
                        {
                            Color px = bmp.GetPixel(x, y);
                            int lum = (int)(0.299 * px.R + 0.587 * px.G + 0.114 * px.B);
                            if (lum < 100) dark++;
                        }
                        if (dark > bestDark)
                        {
                            bestDark = dark;
                            bestY = y;
                        }
                    }

                    if (bestDark >= 6 && bestY >= 34)
                    {
                        return bestY;
                    }
                }
            }
            catch (Exception ex)
            {
                DiagnosticLogger.Error("FindActiveGridRowRelY failed", ex);
            }
            return fallbackRow1Y;
        }

        private static IntPtr FindGridInplaceEditor(IntPtr gridHwnd)
        {
            IntPtr found = IntPtr.Zero;
            NativeMethods.EnumChildWindows(gridHwnd, (h, l) =>
            {
                if (!NativeMethods.IsWindowVisible(h)) return true;
                string cls = NativeMethods.GetClassNameText(h);
                if (cls.IndexOf("Inplace", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    cls.IndexOf("Edit", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    cls.IndexOf("Combo", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    found = h;
                    return false;
                }
                return true;
            }, IntPtr.Zero);
            return found;
        }

        public static bool IsGridPopupDropdownOpen(uint pmPid)
        {
            if (pmPid == 0) return false;
            bool open = false;
            NativeMethods.EnumWindows((h, l) =>
            {
                if (!NativeMethods.IsWindowVisible(h)) return true;
                uint pid;
                NativeMethods.GetWindowThreadProcessId(h, out pid);
                if (pid != pmPid) return true;

                string cls = NativeMethods.GetClassNameText(h);
                if (cls.IndexOf("PopupDataList", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    cls.IndexOf("PopupList", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    cls.IndexOf("LookupListBox", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    cls.Equals("ComboLBox", StringComparison.OrdinalIgnoreCase) ||
                    cls.IndexOf("DropDown", StringComparison.OrdinalIgnoreCase) >= 0)
                {
                    open = true;
                    return false;
                }
                return true;
            }, IntPtr.Zero);
            return open;
        }

        /// <summary>
        /// Watches for PostalMate's email receipt dialog over TFormDropOff and
        /// automatically skips/prints immediately unless the user explicitly requested email.
        /// Never dismisses error, warning, or QR dialogs.
        /// </summary>
        public void CheckAndHandleEmailPopup()
        {
            var c = Current;
            if (c.ProcessId == 0) return;
            if (!c.IsDropOffOpen && DateTime.UtcNow > _recentDropOffUntil) return;

            bool userAllowedEmail = DateTime.UtcNow < _allowEmailPopupUntil;

            var candidateDialogs = new List<IntPtr>();
            NativeMethods.EnumWindows((hWnd, lParam) =>
            {
                if (hWnd == c.DropOffWindow || hWnd == c.MainShipWindow || hWnd == c.ActiveShipWindow) return true;
                if (!NativeMethods.IsWindowVisible(hWnd)) return true;
                if (!NativeMethods.IsWindowEnabled(hWnd)) return true;
                uint pid;
                NativeMethods.GetWindowThreadProcessId(hWnd, out pid);
                if (pid != c.ProcessId) return true;

                string cls = NativeMethods.GetClassNameText(hWnd);
                if (IsIgnoredAuxiliaryWindowClass(cls)) return true;

                // Dedicated, exact handler for PostalMate's "Receipt Options" popup
                if (cls == "TFormPMReceiptPrintConfirm")
                {
                    candidateDialogs.Insert(0, hWnd);
                    return true;
                }

                candidateDialogs.Add(hWnd);
                return true;
            }, IntPtr.Zero);

            foreach (IntPtr dlg in candidateDialogs)
            {
                if (_dismissedDialogs.Contains(dlg)) continue;

                string dlgClass = NativeMethods.GetClassNameText(dlg);
                if (dlgClass == "TFormPMReceiptPrintConfirm")
                {
                    if (_loggedDialogs.Add(dlg))
                    {
                        DiagnosticLogger.Info("Receipt Options dialog (TFormPMReceiptPrintConfirm) detected.");
                    }

                    if (!_settings.AutoSkipEmailReceipt || userAllowedEmail)
                    {
                        continue;
                    }

                    _dismissedDialogs.Add(dlg);
                    HandleReceiptOptionsDialogAsync(dlg);
                    continue;
                }

                var info = InspectDialog(dlg);

                if (_loggedDialogs.Add(dlg))
                {
                    DiagnosticLogger.Info(string.Format(
                        "Modal over DropOff detected: Class='{0}' Title='{1}' Buttons=[{2}] Checks=[{3}] Labels=[{4}] Edits={5}",
                        info.ClassName,
                        info.Title,
                        string.Join(" | ", info.Buttons.Select(b => b.Caption)),
                        string.Join(" | ", info.CheckBoxes),
                        string.Join(" | ", info.LabelTexts.Take(8)),
                        info.EditCount));
                }

                if (!_settings.AutoSkipEmailReceipt || userAllowedEmail)
                    continue;

                // Safety: never auto-dismiss errors, warnings, QR dialogs, or delete confirmations
                if (info.LooksLikeErrorOrWarning())
                    continue;

                if (!info.LooksLikeEmailReceiptDialog(_settings.EmailDialogClassOverride))
                    continue;

                IntPtr targetBtn = info.SelectPrintOrSkipButton(_settings.EmailDialogButtonOverride);
                if (targetBtn != IntPtr.Zero)
                {
                    string btnText = NormalizeCaption(NativeMethods.GetWindowCaption(targetBtn));
                    _dismissedDialogs.Add(dlg);
                    DiagnosticLogger.Info(string.Format(
                        "Auto-suppressing email receipt dialog Class='{0}' by clicking '{1}'",
                        info.ClassName, btnText));
                    NativeMethods.PostMessage(targetBtn, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
                    EmitStatus("Email popup skipped ('" + btnText + "') → Printing");
                }
                else
                {
                    DiagnosticLogger.Warn(string.Format(
                        "Matched email dialog Class='{0}' but no unambiguous Print/Skip button found. Buttons=[{1}]. Set EmailDialogButtonOverride in settings.ini.",
                        info.ClassName,
                        string.Join(", ", info.Buttons.Select(b => b.Caption))));
                    EmitStatus("Email popup seen — check log to pin button");
                }
            }
        }

        private void HandleReceiptOptionsDialogAsync(IntPtr dlgHwnd)
        {
            Task.Run(() =>
            {
                try
                {
                    // Brief settle delay so Delphi finishes painting TSSCheckBox state
                    Thread.Sleep(25);
                    if (!NativeMethods.IsWindow(dlgHwnd) || !NativeMethods.IsWindowVisible(dlgHwnd))
                        return;

                    IntPtr printedChk = IntPtr.Zero;
                    IntPtr emailedChk = IntPtr.Zero;
                    IntPtr okBtn = IntPtr.Zero;

                    NativeMethods.EnumChildWindows(dlgHwnd, (h, l) =>
                    {
                        if (!NativeMethods.IsWindowVisible(h)) return true;
                        string cls = NativeMethods.GetClassNameText(h);
                        string txt = NormalizeCaption(NativeMethods.GetWindowCaption(h));

                        if (cls == "TSSCheckBox" || cls == "TCheckBox")
                        {
                            if (txt.Equals("Printed", StringComparison.OrdinalIgnoreCase))
                                printedChk = h;
                            else if (txt.Equals("Emailed", StringComparison.OrdinalIgnoreCase))
                                emailedChk = h;
                        }
                        else if (cls == "TBitBtn" || cls == "TButton")
                        {
                            if (txt.Equals("OK", StringComparison.OrdinalIgnoreCase))
                                okBtn = h;
                        }
                        return true;
                    }, IntPtr.Zero);

                    if (okBtn == IntPtr.Zero || printedChk == IntPtr.Zero || emailedChk == IntPtr.Zero)
                    {
                        DiagnosticLogger.Warn(string.Format(
                            "TFormPMReceiptPrintConfirm missing expected controls: Printed=0x{0:X} Emailed=0x{1:X} OK=0x{2:X}",
                            printedChk.ToInt64(), emailedChk.ToInt64(), okBtn.ToInt64()));
                        EmitStatus("Receipt Options layout changed — left open safely");
                        return;
                    }

                    bool printedChecked = IsTssCheckBoxChecked(printedChk);
                    bool emailedChecked = IsTssCheckBoxChecked(emailedChk);
                    DiagnosticLogger.Info(string.Format(
                        "Receipt Options initial state: Printed={0} Emailed={1}",
                        printedChecked, emailedChecked));

                    // Step 1: Ensure Emailed is UNCHECKED
                    if (emailedChecked)
                    {
                        ToggleTssCheckBox(emailedChk);
                        Thread.Sleep(35);
                        emailedChecked = IsTssCheckBoxChecked(emailedChk);
                        if (emailedChecked)
                        {
                            // Fallback: tagged screen click directly on the checkbox (restoring cursor)
                            ClickControlCenterTagged(emailedChk);
                            Thread.Sleep(45);
                            emailedChecked = IsTssCheckBoxChecked(emailedChk);
                        }
                    }

                    // Step 2: Ensure Printed is CHECKED
                    if (!printedChecked)
                    {
                        ToggleTssCheckBox(printedChk);
                        Thread.Sleep(35);
                        printedChecked = IsTssCheckBoxChecked(printedChk);
                        if (!printedChecked)
                        {
                            ClickControlCenterTagged(printedChk);
                            Thread.Sleep(45);
                            printedChecked = IsTssCheckBoxChecked(printedChk);
                        }
                    }

                    DiagnosticLogger.Info(string.Format(
                        "Receipt Options verified state before OK: Printed={0} Emailed={1}",
                        printedChecked, emailedChecked));

                    // Strict safety check: ONLY click OK when Printed=true AND Emailed=false
                    if (printedChecked && !emailedChecked)
                    {
                        NativeMethods.PostMessage(okBtn, NativeMethods.BM_CLICK, IntPtr.Zero, IntPtr.Zero);
                        EmitStatus("Receipt Options skipped → Printing receipt");
                        DiagnosticLogger.Info("Receipt Options confirmed: Printed=True, Emailed=False -> clicked OK.");
                    }
                    else
                    {
                        DiagnosticLogger.Warn(string.Format(
                            "Safety abort on Receipt Options: Printed={0} Emailed={1} — did NOT click OK.",
                            printedChecked, emailedChecked));
                        EmitStatus("Could not verify Printed-only state — check dialog");
                    }
                }
                catch (Exception ex)
                {
                    DiagnosticLogger.Error("HandleReceiptOptionsDialogAsync failed", ex);
                }
            });
        }

        /// <summary>
        /// Reads the actual visual checkmark of Delphi's custom TSSCheckBox using PrintWindow.
        /// Works even if another window is partially overlapping, and never relies on BM_GETCHECK
        /// (which TSSCheckBox does not implement).
        /// </summary>
        private static bool IsTssCheckBoxChecked(IntPtr chkHwnd)
        {
            if (chkHwnd == IntPtr.Zero || !NativeMethods.IsWindow(chkHwnd)) return false;

            // Standard TCheckBox fallback
            if (NativeMethods.GetClassNameText(chkHwnd) == "TCheckBox")
            {
                int st = NativeMethods.SendMessage(chkHwnd, NativeMethods.BM_GETCHECK, IntPtr.Zero, IntPtr.Zero).ToInt32();
                return st == NativeMethods.BST_CHECKED;
            }

            NativeMethods.RECT r;
            if (!NativeMethods.GetWindowRect(chkHwnd, out r) || r.Width < 20 || r.Height < 16)
                return false;

            using (var bmp = new Bitmap(r.Width, r.Height))
            {
                using (var g = Graphics.FromImage(bmp))
                {
                    IntPtr hdc = g.GetHdc();
                    try
                    {
                        NativeMethods.PrintWindow(chkHwnd, hdc, 0);
                    }
                    finally
                    {
                        g.ReleaseHdc(hdc);
                    }
                }

                // Checkmark glyph sits strictly inside the left checkbox square: x=[4..26], y=[4..Height-4]
                int maxX = Math.Min(27, r.Width - 1);
                int maxY = Math.Min(r.Height - 3, 29);
                int darkPixels = 0;
                for (int y = 4; y < maxY; y++)
                {
                    for (int x = 4; x < maxX; x++)
                    {
                        Color px = bmp.GetPixel(x, y);
                        int lum = (int)(0.299 * px.R + 0.587 * px.G + 0.114 * px.B);
                        if (lum < 100) darkPixels++;
                    }
                }
                // Verified on live TSSCheckBox: checked has ~100+ dark checkmark pixels; unchecked has ~0
                return darkPixels >= 20;
            }
        }

        private static void ToggleTssCheckBox(IntPtr chkHwnd)
        {
            IntPtr lp = NativeMethods.MakeLParam(14, 16);
            NativeMethods.PostMessage(chkHwnd, NativeMethods.WM_LBUTTONDOWN, (IntPtr)1, lp);
            NativeMethods.PostMessage(chkHwnd, NativeMethods.WM_LBUTTONUP, IntPtr.Zero, lp);
        }

        private static void ClickControlCenterTagged(IntPtr hwnd)
        {
            NativeMethods.RECT r;
            if (!NativeMethods.GetWindowRect(hwnd, out r)) return;
            NativeMethods.POINT prev;
            NativeMethods.GetCursorPos(out prev);
            SendTaggedClick(r.Left + 14, (r.Top + r.Bottom) / 2);
            NativeMethods.SetCursorPos(prev.X, prev.Y);
        }

        private static bool IsIgnoredAuxiliaryWindowClass(string cls)
        {
            if (string.IsNullOrEmpty(cls)) return true;
            return cls == "TApplication" ||
                   cls == "TFormMainShip" ||
                   cls == "TFormDropOff" ||
                   cls == "TFrmWaitDialog" ||
                   cls == "TFormDropOffQRCode" ||
                   cls == "TPUtilWindow" ||
                   cls == "IME" ||
                   cls == "MSCTFIME UI" ||
                   cls == "ComboLBox" ||
                   cls == "GDI+ Hook Window Class" ||
                   cls.StartsWith("Chrome_", StringComparison.OrdinalIgnoreCase) ||
                   cls.StartsWith("Base_Power", StringComparison.OrdinalIgnoreCase) ||
                   cls.IndexOf("Popup", StringComparison.OrdinalIgnoreCase) >= 0 ||
                   cls.IndexOf("LookupListBox", StringComparison.OrdinalIgnoreCase) >= 0 ||
                   cls.IndexOf("HintWindow", StringComparison.OrdinalIgnoreCase) >= 0;
        }

        private sealed class ButtonInfo
        {
            public IntPtr Hwnd;
            public string Caption;
        }

        private sealed class DialogInfo
        {
            public string ClassName = "";
            public string Title = "";
            public List<ButtonInfo> Buttons = new List<ButtonInfo>();
            public List<string> CheckBoxes = new List<string>();
            public List<string> LabelTexts = new List<string>();
            public int EditCount;

            private string AllStaticText()
            {
                return (ClassName + " " + Title + " " +
                        string.Join(" ", LabelTexts) + " " +
                        string.Join(" ", CheckBoxes) + " " +
                        string.Join(" ", Buttons.Select(b => b.Caption))).ToLowerInvariant();
            }

            public bool LooksLikeErrorOrWarning()
            {
                string all = AllStaticText();
                string[] blocked =
                {
                    "error", "invalid", "failed", "unable", "cannot", "not found",
                    "duplicate", "warning", "exception", "timeout", "qr code",
                    "reconnect", "delete", "void", "are you sure you want to close",
                    "unrecognized", "server", "500", "isc "
                };
                return blocked.Any(k => all.Contains(k));
            }

            public bool LooksLikeEmailReceiptDialog(string classOverride)
            {
                if (!string.IsNullOrWhiteSpace(classOverride) &&
                    ClassName.Equals(classOverride.Trim(), StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }

                string all = AllStaticText();
                bool mentionsEmail = all.Contains("email") || all.Contains("e-mail");
                bool mentionsReceiptOrPrint =
                    all.Contains("receipt") || all.Contains("print") ||
                    ClassName.IndexOf("Email", StringComparison.OrdinalIgnoreCase) >= 0 ||
                    ClassName.IndexOf("Receipt", StringComparison.OrdinalIgnoreCase) >= 0;

                if (mentionsEmail && mentionsReceiptOrPrint) return true;

                // Also match dedicated email prompt dialogs that have Email label + Print/Skip/No/Cancel/Send buttons
                if (mentionsEmail && Buttons.Any(b =>
                {
                    string c = b.Caption.ToLowerInvariant();
                    return c.Contains("print") || c.Contains("skip") || c.Contains("send") || c == "no" || c == "no thanks";
                }))
                {
                    return true;
                }

                return false;
            }

            public IntPtr SelectPrintOrSkipButton(string buttonOverride)
            {
                if (!string.IsNullOrWhiteSpace(buttonOverride))
                {
                    var exact = Buttons.FirstOrDefault(b =>
                        b.Caption.Equals(buttonOverride.Trim(), StringComparison.OrdinalIgnoreCase));
                    if (exact != null) return exact.Hwnd;
                }

                // 1. Explicit Print / Print Receipt / Print Only button (never Print QR)
                var printBtn = Buttons.FirstOrDefault(b =>
                {
                    string c = b.Caption.ToLowerInvariant();
                    return c.Contains("print") && !c.Contains("qr");
                });
                if (printBtn != null) return printBtn.Hwnd;

                // 2. Explicit Skip / No Email / No Thanks / Don't Send button
                var skipBtn = Buttons.FirstOrDefault(b =>
                {
                    string c = b.Caption.ToLowerInvariant();
                    return c.Contains("skip") || c.Contains("no email") ||
                           c.Contains("no thanks") || c.Contains("don't send") ||
                           c.Contains("do not email") || c.Contains("paper");
                });
                if (skipBtn != null) return skipBtn.Hwnd;

                // 3. Yes / No confirmation dialog asking "Email receipt?" -> pick No
                bool hasYes = Buttons.Any(b => b.Caption.Equals("Yes", StringComparison.OrdinalIgnoreCase));
                var noBtn = Buttons.FirstOrDefault(b => b.Caption.Equals("No", StringComparison.OrdinalIgnoreCase));
                if (hasYes && noBtn != null) return noBtn.Hwnd;

                // 4. Send / Email + Cancel (or Close) dialog -> pick Cancel/Close
                bool hasSendOrEmail = Buttons.Any(b =>
                {
                    string c = b.Caption.ToLowerInvariant();
                    return c.Contains("send") || c.Equals("email", StringComparison.OrdinalIgnoreCase);
                });
                if (hasSendOrEmail)
                {
                    var cancelBtn = Buttons.FirstOrDefault(b =>
                    {
                        string c = b.Caption.ToLowerInvariant();
                        return c.Equals("cancel", StringComparison.OrdinalIgnoreCase) ||
                               c.Equals("close", StringComparison.OrdinalIgnoreCase) ||
                               c.Equals("none", StringComparison.OrdinalIgnoreCase);
                    });
                    if (cancelBtn != null) return cancelBtn.Hwnd;
                }

                // 5. Email input dialog with OK + Cancel where Cancel cancels email and prints,
                // OR OK with empty email proceeds — do not guess blindly if ambiguous unless OK is alone.
                if (Buttons.Count == 1 && Buttons[0].Caption.Equals("OK", StringComparison.OrdinalIgnoreCase))
                    return Buttons[0].Hwnd;

                return IntPtr.Zero;
            }
        }

        private static DialogInfo InspectDialog(IntPtr dlgHwnd)
        {
            var info = new DialogInfo
            {
                ClassName = NativeMethods.GetClassNameText(dlgHwnd),
                Title = NormalizeCaption(NativeMethods.GetWindowCaption(dlgHwnd))
            };

            NativeMethods.EnumChildWindows(dlgHwnd, (h, l) =>
            {
                if (!NativeMethods.IsWindowVisible(h)) return true;
                string cls = NativeMethods.GetClassNameText(h);
                string txt = NormalizeCaption(NativeMethods.GetWindowCaption(h));

                if (cls == "TBitBtn" || cls == "TButton" || cls == "Button")
                {
                    if (!string.IsNullOrEmpty(txt))
                        info.Buttons.Add(new ButtonInfo { Hwnd = h, Caption = txt });
                }
                else if (cls == "TCheckBox")
                {
                    if (!string.IsNullOrEmpty(txt))
                        info.CheckBoxes.Add(txt);
                }
                else if (cls == "TEdit" || cls == "Edit")
                {
                    info.EditCount++;
                }
                else if (cls == "TGroupBox" || cls == "Static")
                {
                    if (!string.IsNullOrEmpty(txt))
                        info.LabelTexts.Add(txt);
                }
                return true;
            }, IntPtr.Zero);

            // Also read Delphi windowless TLabel captions safely via UIA (never reading Edit values)
            try
            {
                var root = AutomationElement.FromHandle(dlgHwnd);
                if (root != null)
                {
                    var textCond = new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Text);
                    var texts = root.FindAll(TreeScope.Descendants, textCond);
                    int cap = Math.Min(texts.Count, 12);
                    for (int i = 0; i < cap; i++)
                    {
                        string name = NormalizeCaption(texts[i].Current.Name);
                        if (!string.IsNullOrEmpty(name) && !info.LabelTexts.Contains(name))
                            info.LabelTexts.Add(name);
                    }
                }
            }
            catch
            {
                // UIA optional fallback
            }

            return info;
        }

        private static string NormalizeCaption(string raw)
        {
            if (string.IsNullOrEmpty(raw)) return string.Empty;
            return raw.Replace("&", "").Replace("\r\n", " ").Replace("\n", " ").Trim();
        }

        private static void SendTaggedKey(ushort vk, bool extended)
        {
            uint ext = extended ? NativeMethods.KEYEVENTF_EXTENDEDKEY : 0;
            var inputs = new NativeMethods.INPUT[2];
            inputs[0].type = NativeMethods.INPUT_KEYBOARD;
            inputs[0].U.ki.wVk = vk;
            inputs[0].U.ki.dwFlags = ext;
            inputs[0].U.ki.dwExtraInfo = SyntheticTag;

            inputs[1].type = NativeMethods.INPUT_KEYBOARD;
            inputs[1].U.ki.wVk = vk;
            inputs[1].U.ki.dwFlags = ext | NativeMethods.KEYEVENTF_KEYUP;
            inputs[1].U.ki.dwExtraInfo = SyntheticTag;

            NativeMethods.SendInput(2, inputs, Marshal.SizeOf(typeof(NativeMethods.INPUT)));
        }

        private static void SendTaggedAltKey(ushort vk, bool extended)
        {
            uint ext = extended ? NativeMethods.KEYEVENTF_EXTENDEDKEY : 0;
            var inputs = new NativeMethods.INPUT[4];
            inputs[0].type = NativeMethods.INPUT_KEYBOARD;
            inputs[0].U.ki.wVk = (ushort)NativeMethods.VK_MENU;
            inputs[0].U.ki.dwExtraInfo = SyntheticTag;

            inputs[1].type = NativeMethods.INPUT_KEYBOARD;
            inputs[1].U.ki.wVk = vk;
            inputs[1].U.ki.dwFlags = ext;
            inputs[1].U.ki.dwExtraInfo = SyntheticTag;

            inputs[2].type = NativeMethods.INPUT_KEYBOARD;
            inputs[2].U.ki.wVk = vk;
            inputs[2].U.ki.dwFlags = ext | NativeMethods.KEYEVENTF_KEYUP;
            inputs[2].U.ki.dwExtraInfo = SyntheticTag;

            inputs[3].type = NativeMethods.INPUT_KEYBOARD;
            inputs[3].U.ki.wVk = (ushort)NativeMethods.VK_MENU;
            inputs[3].U.ki.dwFlags = NativeMethods.KEYEVENTF_KEYUP;
            inputs[3].U.ki.dwExtraInfo = SyntheticTag;

            NativeMethods.SendInput(4, inputs, Marshal.SizeOf(typeof(NativeMethods.INPUT)));
        }

        private static void SendTaggedClick(int screenX, int screenY)
        {
            NativeMethods.SetCursorPos(screenX, screenY);
            var inputs = new NativeMethods.INPUT[2];
            inputs[0].type = NativeMethods.INPUT_MOUSE;
            inputs[0].U.mi.dwFlags = NativeMethods.MOUSEEVENTF_LEFTDOWN;
            inputs[0].U.mi.dwExtraInfo = SyntheticTag;

            inputs[1].type = NativeMethods.INPUT_MOUSE;
            inputs[1].U.mi.dwFlags = NativeMethods.MOUSEEVENTF_LEFTUP;
            inputs[1].U.mi.dwExtraInfo = SyntheticTag;

            NativeMethods.SendInput(2, inputs, Marshal.SizeOf(typeof(NativeMethods.INPUT)));
        }
    }
}
