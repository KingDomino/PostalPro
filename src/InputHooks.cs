using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace PostalPro
{
    internal sealed class InputHooks : IDisposable
    {
        private const uint LLMHF_INJECTED = 0x00000001;
        private const uint LLKHF_INJECTED = 0x00000010;

        private readonly PostalMateBridge _bridge;
        private readonly AppSettings _settings;
        private readonly Func<IntPtr> _getHudHandle;
        private readonly Func<IntPtr> _getQuickDropOffHandle;
        private readonly Action<Action> _dispatchUi;

        // Keep strong references to delegates so GC never collects them
        private readonly NativeMethods.HookProc _kbProc;
        private readonly NativeMethods.HookProc _mouseProc;
        private readonly NativeMethods.WinEventDelegate _winEventProc;

        private IntPtr _kbHook = IntPtr.Zero;
        private IntPtr _mouseHook = IntPtr.Zero;
        private IntPtr _dialogEventHook = IntPtr.Zero;
        private IntPtr _showEventHook = IntPtr.Zero;

        public InputHooks(
            PostalMateBridge bridge,
            AppSettings settings,
            Func<IntPtr> getHudHandle,
            Func<IntPtr> getQuickDropOffHandle,
            Action<Action> dispatchUi)
        {
            _bridge = bridge;
            _settings = settings;
            _getHudHandle = getHudHandle;
            _getQuickDropOffHandle = getQuickDropOffHandle;
            _dispatchUi = dispatchUi;

            _kbProc = KeyboardHookCallback;
            _mouseProc = MouseHookCallback;
            _winEventProc = WinEventCallback;
        }

        public void Install()
        {
            using (Process curProcess = Process.GetCurrentProcess())
            using (ProcessModule curModule = curProcess.MainModule)
            {
                IntPtr hMod = NativeMethods.GetModuleHandle(curModule.ModuleName);
                _kbHook = NativeMethods.SetWindowsHookEx(NativeMethods.WH_KEYBOARD_LL, _kbProc, hMod, 0);
                _mouseHook = NativeMethods.SetWindowsHookEx(NativeMethods.WH_MOUSE_LL, _mouseProc, hMod, 0);
            }

            // Instant notification when PostalMate opens a dialog or shows a window
            _dialogEventHook = NativeMethods.SetWinEventHook(
                NativeMethods.EVENT_SYSTEM_DIALOGSTART,
                NativeMethods.EVENT_SYSTEM_DIALOGSTART,
                IntPtr.Zero,
                _winEventProc,
                0,
                0,
                NativeMethods.WINEVENT_OUTOFCONTEXT | NativeMethods.WINEVENT_SKIPOWNPROCESS);

            _showEventHook = NativeMethods.SetWinEventHook(
                NativeMethods.EVENT_OBJECT_SHOW,
                NativeMethods.EVENT_OBJECT_SHOW,
                IntPtr.Zero,
                _winEventProc,
                0,
                0,
                NativeMethods.WINEVENT_OUTOFCONTEXT | NativeMethods.WINEVENT_SKIPOWNPROCESS);

            DiagnosticLogger.Info(string.Format(
                "Hooks installed: kb=0x{0:X} mouse=0x{1:X} dlgEvent=0x{2:X} showEvent=0x{3:X}",
                _kbHook.ToInt64(), _mouseHook.ToInt64(), _dialogEventHook.ToInt64(), _showEventHook.ToInt64()));
        }

        private void WinEventCallback(
            IntPtr hWinEventHook, uint eventType, IntPtr hwnd,
            int idObject, int idChild, uint dwEventThread, uint dwmsEventTime)
        {
            if (hwnd == IntPtr.Zero || idObject != 0) return;
            uint pmPid = _bridge.Current.ProcessId;
            if (pmPid == 0) return;

            uint pid;
            NativeMethods.GetWindowThreadProcessId(hwnd, out pid);
            if (pid != pmPid) return;

            // Dispatch immediate popup inspection on UI thread
            _dispatchUi(() => _bridge.CheckAndHandleEmailPopup());
        }

        private IntPtr KeyboardHookCallback(int nCode, IntPtr wParam, IntPtr lParam)
        {
            if (nCode >= 0 && (wParam == (IntPtr)NativeMethods.WM_KEYDOWN || wParam == (IntPtr)NativeMethods.WM_SYSKEYDOWN))
            {
                var kb = (NativeMethods.KBDLLHOOKSTRUCT)Marshal.PtrToStructure(lParam, typeof(NativeMethods.KBDLLHOOKSTRUCT));

                // Never intercept our own synthetic keys or injected scanner keys
                if ((kb.flags & LLKHF_INJECTED) != 0 || kb.dwExtraInfo == PostalMateBridge.SyntheticTag)
                {
                    return NativeMethods.CallNextHookEx(_kbHook, nCode, wParam, lParam);
                }

                IntPtr hudHwnd = _getHudHandle();
                IntPtr quickHwnd = _getQuickDropOffHandle != null ? _getQuickDropOffHandle() : IntPtr.Zero;
                bool pmActive = _bridge.IsPostalMateForeground(hudHwnd, quickHwnd);
                if (pmActive)
                {
                    bool ctrl = NativeMethods.IsKeyDown(NativeMethods.VK_CONTROL);
                    bool shift = NativeMethods.IsKeyDown(NativeMethods.VK_SHIFT);
                    bool alt = NativeMethods.IsKeyDown(NativeMethods.VK_MENU);
                    int vk = (int)kb.vkCode;

                    if (_bridge.Current.IsDropOffOpen)
                    {
                        // Do not hijack shortcuts if a modal popup (error / QR / email prompt) is currently over DropOff
                        bool modalOpen = _bridge.HasOpenModalOverDropOff();
                        if (!modalOpen)
                        {
                            // Ctrl+Enter -> Record & Print immediately (no email popup)
                            if (ctrl && !shift && !alt && vk == NativeMethods.VK_RETURN)
                            {
                                _dispatchUi(() => _bridge.TriggerRecord(requestEmailPopup: false));
                                return (IntPtr)1;
                            }

                            // Ctrl+Shift+Enter -> Record & SHOW email popup
                            if (ctrl && shift && !alt && vk == NativeMethods.VK_RETURN)
                            {
                                _dispatchUi(() => _bridge.TriggerRecord(requestEmailPopup: true));
                                return (IntPtr)1;
                            }

                            // Ctrl+Q -> Print QR code label menu
                            if (ctrl && !shift && !alt && vk == NativeMethods.VK_Q)
                            {
                                _dispatchUi(() => _bridge.TriggerQrCode());
                                return (IntPtr)1;
                            }

                            // Ctrl+R -> Toggle Yes/No receipt checkbox
                            if (ctrl && !shift && !alt && vk == NativeMethods.VK_R)
                            {
                                _dispatchUi(() => _bridge.ToggleNoReceipts());
                                return (IntPtr)1;
                            }

                            // Ctrl+D -> Delete selected item
                            if (ctrl && !shift && !alt && vk == NativeMethods.VK_D)
                            {
                                _dispatchUi(() => _bridge.TriggerDelete());
                                return (IntPtr)1;
                            }

                            // Ctrl+L or F2 -> Focus tracking scan input box
                            if ((ctrl && !shift && !alt && vk == NativeMethods.VK_L) ||
                                (!ctrl && !shift && !alt && vk == NativeMethods.VK_F2))
                            {
                                _dispatchUi(() => _bridge.FocusTrackingInput());
                                return (IntPtr)1;
                            }

                            // F4 -> Open Carrier dropdown cleanly
                            if (!ctrl && !shift && !alt && vk == NativeMethods.VK_F4)
                            {
                                _dispatchUi(() => _bridge.TriggerCarrierDropdownFix(false, 0, 0));
                                return (IntPtr)1;
                            }

                            // Esc -> Close Drop-Off screen (only if no carrier dropdown is currently open)
                            if (!ctrl && !shift && !alt && vk == NativeMethods.VK_ESCAPE)
                            {
                                if (!PostalMateBridge.IsGridPopupDropdownOpen(_bridge.Current.ProcessId))
                                {
                                    _dispatchUi(() => _bridge.TriggerClose());
                                    return (IntPtr)1;
                                }
                            }
                        }
                    }
                    else
                    {
                        // On PostalMate home screen OR mid-shipment: Ctrl+Shift+D opens Drop-Off directly
                        if (ctrl && shift && !alt && vk == NativeMethods.VK_D)
                        {
                            _dispatchUi(() => _bridge.OpenDropOff());
                            return (IntPtr)1;
                        }
                    }
                }
            }

            return NativeMethods.CallNextHookEx(_kbHook, nCode, wParam, lParam);
        }

        private IntPtr MouseHookCallback(int nCode, IntPtr wParam, IntPtr lParam)
        {
            if (nCode >= 0 && wParam == (IntPtr)NativeMethods.WM_LBUTTONUP && _settings.FixDropdownOneClick)
            {
                var ms = (NativeMethods.MSLLHOOKSTRUCT)Marshal.PtrToStructure(lParam, typeof(NativeMethods.MSLLHOOKSTRUCT));

                // Never react to our own synthetic clicks
                if ((ms.flags & LLMHF_INJECTED) == 0 && ms.dwExtraInfo != PostalMateBridge.SyntheticTag)
                {
                    IntPtr hudHwnd = _getHudHandle();
                    if (_bridge.IsDropOffActiveOrOwnedForeground(hudHwnd) &&
                        _bridge.IsPointInGridCarrierZone(ms.pt.X, ms.pt.Y))
                    {
                        int x = ms.pt.X;
                        int y = ms.pt.Y;
                        _bridge.TriggerCarrierDropdownFix(true, x, y);
                    }
                }
            }

            return NativeMethods.CallNextHookEx(_mouseHook, nCode, wParam, lParam);
        }

        public void Dispose()
        {
            if (_kbHook != IntPtr.Zero)
            {
                NativeMethods.UnhookWindowsHookEx(_kbHook);
                _kbHook = IntPtr.Zero;
            }
            if (_mouseHook != IntPtr.Zero)
            {
                NativeMethods.UnhookWindowsHookEx(_mouseHook);
                _mouseHook = IntPtr.Zero;
            }
            if (_dialogEventHook != IntPtr.Zero)
            {
                NativeMethods.UnhookWinEvent(_dialogEventHook);
                _dialogEventHook = IntPtr.Zero;
            }
            if (_showEventHook != IntPtr.Zero)
            {
                NativeMethods.UnhookWinEvent(_showEventHook);
                _showEventHook = IntPtr.Zero;
            }
        }
    }
}
