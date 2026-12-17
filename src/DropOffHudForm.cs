using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Windows.Forms;

namespace PostalPro
{
    internal sealed class DropOffHudForm : Form
    {
        private readonly AppSettings _settings;
        private readonly PostalMateBridge _bridge;
        private readonly QuickDropOffForm _quickDropOff;
        private readonly InputHooks _hooks;
        private readonly Timer _pollTimer;
        private readonly NotifyIcon _trayIcon;

        private HudButton _btnRecordPrint;
        private HudButton _btnRecordEmail;
        private HudButton _btnQr;
        private HudButton _btnReceiptToggle;
        private HudButton _btnDelete;
        private HudButton _btnFocusScan;
        private HudButton _btnCarrierMenu;
        private HudButton _btnToggleSkipEmail;
        private HudButton _btnToggleDropdownFix;
        private Label _lblStatus;

        private ToolStripMenuItem _miStatus;
        private ToolStripMenuItem _miShowHud;
        private ToolStripMenuItem _miShowQuickDropOff;
        private ToolStripMenuItem _miSkipEmail;
        private ToolStripMenuItem _miDropdownFix;

        private bool _dragging;
        private Point _dragStartScreen;
        private int _dragStartOffX;
        private int _dragStartOffY;
        private DateTime _statusExpiresUtc = DateTime.MinValue;
        private string _statusMessage = "Ready";

        private static readonly Color BgDark = Color.FromArgb(20, 24, 33);
        private static readonly Color BorderSubtle = Color.FromArgb(52, 62, 82);
        private static readonly Color TextLight = Color.FromArgb(241, 245, 249);
        private static readonly Color TextMuted = Color.FromArgb(148, 163, 184);

        protected override bool ShowWithoutActivation { get { return true; } }

        protected override CreateParams CreateParams
        {
            get
            {
                var cp = base.CreateParams;
                cp.ExStyle |= NativeMethods.WS_EX_NOACTIVATE |
                              NativeMethods.WS_EX_TOOLWINDOW |
                              NativeMethods.WS_EX_TOPMOST;
                return cp;
            }
        }

        public DropOffHudForm(AppSettings settings)
        {
            _settings = settings;
            _bridge = new PostalMateBridge(_settings);
            _bridge.StatusChanged += OnBridgeStatus;

            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            ShowInTaskbar = false;
            TopMost = true;
            DoubleBuffered = true;
            BackColor = BgDark;
            Size = new Size(760, 86);
            Padding = new Padding(12, 5, 8, 5);

            BuildControls();
            _quickDropOff = new QuickDropOffForm(_settings, () => _bridge.OpenDropOff());
            _trayIcon = BuildTrayIcon();

            // Ensure window handle exists immediately so BeginInvoke works even while hidden in tray
            var unusedHandle = Handle;

            _hooks = new InputHooks(
                _bridge,
                _settings,
                () => IsHandleCreated ? Handle : IntPtr.Zero,
                () => (_quickDropOff != null && _quickDropOff.IsHandleCreated) ? _quickDropOff.Handle : IntPtr.Zero,
                DispatchUi);
            _hooks.Install();

            _pollTimer = new Timer { Interval = 80 };
            _pollTimer.Tick += OnPollTick;
            _pollTimer.Start();

            MouseDown += OnHudMouseDown;
            MouseMove += OnHudMouseMove;
            MouseUp += OnHudMouseUp;

            DiagnosticLogger.Info("PostalPro HUD initialized.");
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == NativeMethods.WM_MOUSEACTIVATE)
            {
                m.Result = (IntPtr)NativeMethods.MA_NOACTIVATE;
                return;
            }
            base.WndProc(ref m);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;

            using (var pen = new Pen(BorderSubtle, 1.5f))
            {
                g.DrawRectangle(pen, 0, 0, Width - 1, Height - 1);
            }

            // Left drag grip dots
            using (var dotBrush = new SolidBrush(Color.FromArgb(90, 105, 130)))
            {
                for (int row = 0; row < 5; row++)
                {
                    int y = 20 + row * 11;
                    g.FillEllipse(dotBrush, 4, y, 3, 3);
                }
            }
        }

        private void BuildControls()
        {
            // Row 1: Primary action buttons
            _btnRecordPrint = new HudButton("Record & Print", "Ctrl+Enter",
                Color.FromArgb(16, 148, 96), Color.FromArgb(20, 175, 114), TextLight);
            _btnRecordPrint.Click += (s, e) => _bridge.TriggerRecord(requestEmailPopup: false);

            _btnRecordEmail = new HudButton("Record + Email", "Ctrl+Shift+Enter",
                Color.FromArgb(37, 99, 235), Color.FromArgb(59, 130, 246), TextLight);
            _btnRecordEmail.Click += (s, e) => _bridge.TriggerRecord(requestEmailPopup: true);

            _btnQr = new HudButton("QR Label", "Ctrl+Q",
                Color.FromArgb(109, 40, 217), Color.FromArgb(124, 58, 237), TextLight);
            _btnQr.Click += (s, e) => _bridge.TriggerQrCode();

            _btnReceiptToggle = new HudButton("Receipt: PRINT", "Ctrl+R",
                Color.FromArgb(22, 101, 52), Color.FromArgb(21, 128, 61), TextLight);
            _btnReceiptToggle.Click += (s, e) => _bridge.ToggleNoReceipts();

            // Row 2: Utilities & Fix toggles
            _btnDelete = new HudButton("Delete", "Ctrl+D",
                Color.FromArgb(127, 29, 29), Color.FromArgb(153, 27, 27), TextLight, compact: true);
            _btnDelete.Click += (s, e) => _bridge.TriggerDelete();

            _btnFocusScan = new HudButton("Scan Box", "F2",
                Color.FromArgb(42, 51, 68), Color.FromArgb(56, 68, 90), TextLight, compact: true);
            _btnFocusScan.Click += (s, e) => _bridge.FocusTrackingInput();

            _btnCarrierMenu = new HudButton("Carrier Menu", "F4",
                Color.FromArgb(42, 51, 68), Color.FromArgb(56, 68, 90), TextLight, compact: true);
            _btnCarrierMenu.Click += (s, e) => _bridge.TriggerCarrierDropdownFix(false, 0, 0);

            _btnToggleSkipEmail = new HudButton("No-Email: ON", "",
                Color.FromArgb(15, 118, 110), Color.FromArgb(20, 140, 130), TextLight, compact: true);
            _btnToggleSkipEmail.Click += (s, e) =>
            {
                _settings.AutoSkipEmailReceipt = !_settings.AutoSkipEmailReceipt;
                _settings.Save();
                SyncToggleStyles();
                OnBridgeStatus(_settings.AutoSkipEmailReceipt
                    ? "Auto-skip email popup: ON"
                    : "Auto-skip email popup: OFF");
            };

            _btnToggleDropdownFix = new HudButton("1-Click Drop: ON", "",
                Color.FromArgb(15, 118, 110), Color.FromArgb(20, 140, 130), TextLight, compact: true);
            _btnToggleDropdownFix.Click += (s, e) =>
            {
                _settings.FixDropdownOneClick = !_settings.FixDropdownOneClick;
                _settings.Save();
                SyncToggleStyles();
                OnBridgeStatus(_settings.FixDropdownOneClick
                    ? "1-click carrier dropdown fix: ON"
                    : "1-click carrier dropdown fix: OFF");
            };

            _lblStatus = new Label
            {
                AutoSize = false,
                ForeColor = TextMuted,
                BackColor = Color.Transparent,
                Font = new Font("Segoe UI", 8.25f, FontStyle.Regular),
                TextAlign = ContentAlignment.MiddleRight,
                Text = "PostalPro Ready"
            };

            Controls.AddRange(new Control[]
            {
                _btnRecordPrint, _btnRecordEmail, _btnQr, _btnReceiptToggle,
                _btnDelete, _btnFocusScan, _btnCarrierMenu,
                _btnToggleSkipEmail, _btnToggleDropdownFix, _lblStatus
            });

            SyncToggleStyles();
            LayoutHudControls();
        }

        private void LayoutHudControls()
        {
            int leftPad = 14;
            int rightPad = 8;
            int gap = 6;
            int availW = Math.Max(480, Width - leftPad - rightPad);

            // Row 1 (height 40)
            int r1Y = 6;
            int r1H = 40;
            int wRec = (int)(availW * 0.27);
            int wEmail = (int)(availW * 0.26);
            int wQr = (int)(availW * 0.21);
            int wRcpt = availW - wRec - wEmail - wQr - (gap * 3);

            int x = leftPad;
            _btnRecordPrint.SetBounds(x, r1Y, wRec, r1H); x += wRec + gap;
            _btnRecordEmail.SetBounds(x, r1Y, wEmail, r1H); x += wEmail + gap;
            _btnQr.SetBounds(x, r1Y, wQr, r1H); x += wQr + gap;
            _btnReceiptToggle.SetBounds(x, r1Y, wRcpt, r1H);

            // Row 2 (height 30)
            int r2Y = r1Y + r1H + 5;
            int r2H = Math.Max(26, Height - r2Y - 5);
            x = leftPad;
            int wDel = 92;
            int wScan = 94;
            int wCar = 108;
            int wSkip = 104;
            int wDrop = 112;

            _btnDelete.SetBounds(x, r2Y, wDel, r2H); x += wDel + gap;
            _btnFocusScan.SetBounds(x, r2Y, wScan, r2H); x += wScan + gap;
            _btnCarrierMenu.SetBounds(x, r2Y, wCar, r2H); x += wCar + gap;
            _btnToggleSkipEmail.SetBounds(x, r2Y, wSkip, r2H); x += wSkip + gap;
            _btnToggleDropdownFix.SetBounds(x, r2Y, wDrop, r2H); x += wDrop + gap;

            int statusW = Math.Max(60, Width - rightPad - x);
            _lblStatus.SetBounds(x, r2Y, statusW, r2H);
        }

        protected override void OnResize(EventArgs e)
        {
            base.OnResize(e);
            if (_btnRecordPrint != null) LayoutHudControls();
        }

        private NotifyIcon BuildTrayIcon()
        {
            var menu = new ContextMenuStrip();
            _miStatus = new ToolStripMenuItem("PostalPro — Waiting for PostalMate...") { Enabled = false };
            menu.Items.Add(_miStatus);
            menu.Items.Add(new ToolStripSeparator());

            _miShowHud = new ToolStripMenuItem("Show Drop-Off Overlay Bar", null, (s, e) =>
            {
                _settings.HudVisible = !_settings.HudVisible;
                _settings.Save();
                SyncToggleStyles();
            }) { Checked = _settings.HudVisible };
            menu.Items.Add(_miShowHud);

            _miShowQuickDropOff = new ToolStripMenuItem("Show Mid-Shipment Drop-Off Button", null, (s, e) =>
            {
                _settings.QuickDropOffButtonVisible = !_settings.QuickDropOffButtonVisible;
                _settings.Save();
                SyncToggleStyles();
            }) { Checked = _settings.QuickDropOffButtonVisible };
            menu.Items.Add(_miShowQuickDropOff);

            _miSkipEmail = new ToolStripMenuItem("Auto-Skip Email Receipt Popup", null, (s, e) =>
            {
                _settings.AutoSkipEmailReceipt = !_settings.AutoSkipEmailReceipt;
                _settings.Save();
                SyncToggleStyles();
            }) { Checked = _settings.AutoSkipEmailReceipt };
            menu.Items.Add(_miSkipEmail);

            _miDropdownFix = new ToolStripMenuItem("1-Click Carrier Dropdown Fix", null, (s, e) =>
            {
                _settings.FixDropdownOneClick = !_settings.FixDropdownOneClick;
                _settings.Save();
                SyncToggleStyles();
            }) { Checked = _settings.FixDropdownOneClick };
            menu.Items.Add(_miDropdownFix);

            menu.Items.Add("Reset Overlay Position", null, (s, e) =>
            {
                _settings.HudOffsetX = 0;
                _settings.HudOffsetY = 0;
                _settings.QuickDropOffOffsetX = 0;
                _settings.QuickDropOffOffsetY = 0;
                _settings.Save();
            });

            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("Open Diagnostic Log", null, (s, e) => OpenInNotepad(DiagnosticLogger.LogPath));
            menu.Items.Add("Open Settings (settings.ini)", null, (s, e) =>
            {
                _settings.Save();
                OpenInNotepad(DiagnosticLogger.SettingsPath);
            });
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("Exit PostalPro", null, (s, e) => Close());

            var icon = new NotifyIcon
            {
                Icon = CreateTrayIconBitmap(),
                Text = "PostalPro — PostalMate Drop-Off Turbo",
                ContextMenuStrip = menu,
                Visible = true
            };
            icon.DoubleClick += (s, e) => OpenInNotepad(DiagnosticLogger.LogPath);
            return icon;
        }

        private static Icon CreateTrayIconBitmap()
        {
            using (var bmp = new Bitmap(32, 32))
            using (var g = Graphics.FromImage(bmp))
            {
                g.SmoothingMode = SmoothingMode.AntiAlias;
                using (var bg = new SolidBrush(Color.FromArgb(16, 148, 96)))
                    g.FillEllipse(bg, 1, 1, 30, 30);
                using (var f = new Font("Segoe UI", 13f, FontStyle.Bold))
                using (var fg = new SolidBrush(Color.White))
                {
                    var sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center };
                    g.DrawString("P", f, fg, new RectangleF(0, 1, 32, 31), sf);
                }
                IntPtr hIcon = bmp.GetHicon();
                return Icon.FromHandle(hIcon);
            }
        }

        private static void OpenInNotepad(string path)
        {
            try
            {
                Directory.CreateDirectory(Path.GetDirectoryName(path));
                if (!File.Exists(path)) File.WriteAllText(path, "");
                Process.Start("notepad.exe", "\"" + path + "\"");
            }
            catch
            {
            }
        }

        private void SyncToggleStyles()
        {
            if (_miShowHud != null) _miShowHud.Checked = _settings.HudVisible;
            if (_miShowQuickDropOff != null) _miShowQuickDropOff.Checked = _settings.QuickDropOffButtonVisible;
            if (_miSkipEmail != null) _miSkipEmail.Checked = _settings.AutoSkipEmailReceipt;
            if (_miDropdownFix != null) _miDropdownFix.Checked = _settings.FixDropdownOneClick;

            _btnToggleSkipEmail.Title = _settings.AutoSkipEmailReceipt ? "No-Email: ON" : "No-Email: OFF";
            _btnToggleSkipEmail.SetColors(
                _settings.AutoSkipEmailReceipt ? Color.FromArgb(15, 118, 110) : Color.FromArgb(71, 85, 105),
                _settings.AutoSkipEmailReceipt ? Color.FromArgb(20, 140, 130) : Color.FromArgb(100, 116, 139));

            _btnToggleDropdownFix.Title = _settings.FixDropdownOneClick ? "1-Click Drop: ON" : "1-Click Drop: OFF";
            _btnToggleDropdownFix.SetColors(
                _settings.FixDropdownOneClick ? Color.FromArgb(15, 118, 110) : Color.FromArgb(71, 85, 105),
                _settings.FixDropdownOneClick ? Color.FromArgb(20, 140, 130) : Color.FromArgb(100, 116, 139));
        }

        private void DispatchUi(Action action)
        {
            if (IsDisposed || !IsHandleCreated) return;
            try
            {
                BeginInvoke(action);
            }
            catch
            {
            }
        }

        private void OnBridgeStatus(string message)
        {
            DispatchUi(() =>
            {
                _statusMessage = message;
                _statusExpiresUtc = DateTime.UtcNow.AddSeconds(4);
                _lblStatus.Text = message;
                _lblStatus.ForeColor = Color.FromArgb(125, 211, 252);
            });
        }

        private void OnPollTick(object sender, EventArgs e)
        {
            var c = _bridge.Refresh();

            // Always run email popup detector while Drop-Off is open or just closed
            if (c.ProcessId != 0)
            {
                _bridge.CheckAndHandleEmailPopup();
            }

            // Update tray status
            if (c.ProcessId == 0)
                _miStatus.Text = "PostalPro — Waiting for PostalMate (PM_Win)...";
            else if (c.IsDropOffOpen)
                _miStatus.Text = "PostalPro — Active on Drop-Off Screen";
            else if (c.CanOpenDropOffMidShipment)
                _miStatus.Text = "PostalPro — Mid-Shipment (Ctrl+Shift+D opens Drop-Off)";
            else
                _miStatus.Text = "PostalPro — Connected (Ctrl+Shift+D opens Drop-Off)";

            IntPtr hudHandle = IsHandleCreated ? Handle : IntPtr.Zero;
            IntPtr quickHandle = (_quickDropOff != null && _quickDropOff.IsHandleCreated) ? _quickDropOff.Handle : IntPtr.Zero;
            bool pmForeground = _bridge.IsPostalMateForeground(hudHandle, quickHandle);

            // Show floating "Drop-Off" launcher button in the gray margin on active shipping screens
            bool shouldShowQuickDropOff =
                _settings.QuickDropOffButtonVisible &&
                c.CanOpenDropOffMidShipment &&
                !NativeMethods.IsIconic(c.ActiveShipWindow) &&
                !_bridge.HasOpenModalOverShippingScreen() &&
                pmForeground;

            if (_quickDropOff != null)
            {
                _quickDropOff.SyncForShippingScreen(c, shouldShowQuickDropOff);
            }

            bool shouldShow =
                _settings.HudVisible &&
                c.IsDropOffOpen &&
                !NativeMethods.IsIconic(c.DropOffWindow) &&
                !_bridge.HasOpenModalOverDropOff() &&
                pmForeground;

            if (!shouldShow)
            {
                if (Visible) Hide();
                return;
            }

            // Sync live button enabled states & receipt checkbox state from PostalMate
            bool recEnabled = c.IsRecordEnabled;
            _btnRecordPrint.IsActionEnabled = recEnabled;
            _btnRecordEmail.IsActionEnabled = recEnabled;
            _btnDelete.IsActionEnabled = c.IsDeleteEnabled;

            bool noReceipt = c.IsNoReceiptsChecked;
            if (noReceipt)
            {
                _btnReceiptToggle.Title = "NO RECEIPT";
                _btnReceiptToggle.SetColors(Color.FromArgb(180, 83, 9), Color.FromArgb(217, 119, 6));
            }
            else
            {
                _btnReceiptToggle.Title = "Receipt: PRINT";
                _btnReceiptToggle.SetColors(Color.FromArgb(22, 101, 52), Color.FromArgb(21, 128, 61));
            }

            if (DateTime.UtcNow > _statusExpiresUtc)
            {
                _lblStatus.Text = recEnabled ? "Ready • Ctrl+Enter to record" : "Ready • Scan barcode";
                _lblStatus.ForeColor = TextMuted;
            }

            // Dock seamlessly into TFormDropOff's bottom-left footer area next to Record button
            PositionOnDropOff(c);

            if (!Visible)
            {
                Show();
                NativeMethods.SetWindowPos(
                    Handle, NativeMethods.HWND_TOPMOST, Left, Top, Width, Height,
                    NativeMethods.SWP_NOACTIVATE | NativeMethods.SWP_SHOWWINDOW);
            }
        }

        private void PositionOnDropOff(DropOffControls c)
        {
            if (_dragging) return;

            NativeMethods.RECT dropRect;
            if (!NativeMethods.GetWindowRect(c.DropOffWindow, out dropRect)) return;

            int targetX;
            int targetY;
            int targetW;
            int targetH;

            NativeMethods.RECT footerRect;
            NativeMethods.RECT recRect;
            if (c.FooterPanel != IntPtr.Zero && c.RecordButton != IntPtr.Zero &&
                NativeMethods.GetWindowRect(c.FooterPanel, out footerRect) &&
                NativeMethods.GetWindowRect(c.RecordButton, out recRect) &&
                recRect.Left - footerRect.Left >= 520)
            {
                targetX = footerRect.Left + 14 + _settings.HudOffsetX;
                targetY = recRect.Top + _settings.HudOffsetY;
                targetW = Math.Min(820, (recRect.Left - footerRect.Left) - 24);
                targetH = Math.Max(82, Math.Min(92, recRect.Height));
            }
            else
            {
                targetW = 760;
                targetH = 86;
                targetX = dropRect.Left + 24 + _settings.HudOffsetX;
                targetY = dropRect.Bottom - targetH - 18 + _settings.HudOffsetY;
            }

            if (Left != targetX || Top != targetY || Width != targetW || Height != targetH)
            {
                SetBounds(targetX, targetY, targetW, targetH);
            }
        }

        private void OnHudMouseDown(object sender, MouseEventArgs e)
        {
            if (e.Button == MouseButtons.Left)
            {
                _dragging = true;
                _dragStartScreen = Cursor.Position;
                _dragStartOffX = _settings.HudOffsetX;
                _dragStartOffY = _settings.HudOffsetY;
            }
        }

        private void OnHudMouseMove(object sender, MouseEventArgs e)
        {
            if (_dragging)
            {
                var cur = Cursor.Position;
                int dx = cur.X - _dragStartScreen.X;
                int dy = cur.Y - _dragStartScreen.Y;
                _settings.HudOffsetX = _dragStartOffX + dx;
                _settings.HudOffsetY = _dragStartOffY + dy;
                Location = new Point(Left + (cur.X - _dragStartScreen.X), Top + (cur.Y - _dragStartScreen.Y));
                _dragStartScreen = cur;
                _dragStartOffX = _settings.HudOffsetX;
                _dragStartOffY = _settings.HudOffsetY;
            }
        }

        private void OnHudMouseUp(object sender, MouseEventArgs e)
        {
            if (_dragging)
            {
                _dragging = false;
                _settings.Save();
            }
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            _pollTimer.Stop();
            _pollTimer.Dispose();
            _hooks.Dispose();
            if (_quickDropOff != null)
            {
                _quickDropOff.Close();
                _quickDropOff.Dispose();
            }
            _trayIcon.Visible = false;
            _trayIcon.Dispose();
            DiagnosticLogger.Info("PostalPro exiting cleanly.");
            base.OnFormClosing(e);
            Application.ExitThread();
        }

        private sealed class HudButton : Control
        {
            private Color _normalBg;
            private Color _hoverBg;
            private readonly Color _fg;
            private readonly bool _compact;
            private bool _hovered;
            private bool _pressed;
            private bool _actionEnabled = true;

            public string Title { get; set; }
            public string Shortcut { get; set; }

            public bool IsActionEnabled
            {
                get { return _actionEnabled; }
                set
                {
                    if (_actionEnabled != value)
                    {
                        _actionEnabled = value;
                        Invalidate();
                    }
                }
            }

            public HudButton(string title, string shortcut, Color normalBg, Color hoverBg, Color fg, bool compact = false)
            {
                Title = title;
                Shortcut = shortcut;
                _normalBg = normalBg;
                _hoverBg = hoverBg;
                _fg = fg;
                _compact = compact;
                DoubleBuffered = true;
                Cursor = Cursors.Hand;
                SetStyle(ControlStyles.Selectable, false);
            }

            public void SetColors(Color normalBg, Color hoverBg)
            {
                if (_normalBg != normalBg || _hoverBg != hoverBg)
                {
                    _normalBg = normalBg;
                    _hoverBg = hoverBg;
                    Invalidate();
                }
            }

            protected override void OnMouseEnter(EventArgs e) { _hovered = true; Invalidate(); base.OnMouseEnter(e); }
            protected override void OnMouseLeave(EventArgs e) { _hovered = false; _pressed = false; Invalidate(); base.OnMouseLeave(e); }
            protected override void OnMouseDown(MouseEventArgs e) { if (e.Button == MouseButtons.Left) { _pressed = true; Invalidate(); } base.OnMouseDown(e); }
            protected override void OnMouseUp(MouseEventArgs e) { _pressed = false; Invalidate(); base.OnMouseUp(e); }

            protected override void OnPaint(PaintEventArgs e)
            {
                var g = e.Graphics;
                g.SmoothingMode = SmoothingMode.AntiAlias;
                g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.ClearTypeGridFit;

                Color bg = !_actionEnabled
                    ? Color.FromArgb(35, 41, 54)
                    : (_pressed ? ControlPaint.Dark(_normalBg, 0.1f) : (_hovered ? _hoverBg : _normalBg));
                Color textCol = _actionEnabled ? _fg : Color.FromArgb(100, 116, 139);

                using (var path = RoundedRect(new Rectangle(0, 0, Width - 1, Height - 1), 6))
                using (var brush = new SolidBrush(bg))
                using (var border = new Pen(Color.FromArgb(70, 255, 255, 255), 1f))
                {
                    g.FillPath(brush, path);
                    g.DrawPath(border, path);
                }

                if (_compact)
                {
                    string display = string.IsNullOrEmpty(Shortcut) ? Title : (Title + " [" + Shortcut + "]");
                    using (var font = new Font("Segoe UI", 8.0f, FontStyle.Bold))
                    using (var tb = new SolidBrush(textCol))
                    {
                        var sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center };
                        g.DrawString(display, font, tb, new RectangleF(2, 0, Width - 4, Height), sf);
                    }
                }
                else
                {
                    using (var titleFont = new Font("Segoe UI", 9.0f, FontStyle.Bold))
                    using (var keyFont = new Font("Segoe UI", 7.25f, FontStyle.Regular))
                    using (var tb = new SolidBrush(textCol))
                    using (var kb = new SolidBrush(_actionEnabled ? Color.FromArgb(220, 235, 250) : Color.FromArgb(85, 96, 115)))
                    {
                        var sf = new StringFormat { Alignment = StringAlignment.Center, LineAlignment = StringAlignment.Center };
                        g.DrawString(Title, titleFont, tb, new RectangleF(2, 2, Width - 4, Height * 0.56f), sf);
                        if (!string.IsNullOrEmpty(Shortcut))
                        {
                            g.DrawString(Shortcut, keyFont, kb, new RectangleF(2, Height * 0.52f, Width - 4, Height * 0.44f), sf);
                        }
                    }
                }
            }

            private static GraphicsPath RoundedRect(Rectangle bounds, int radius)
            {
                int d = radius * 2;
                var path = new GraphicsPath();
                path.AddArc(bounds.X, bounds.Y, d, d, 180, 90);
                path.AddArc(bounds.Right - d, bounds.Y, d, d, 270, 90);
                path.AddArc(bounds.Right - d, bounds.Bottom - d, d, d, 0, 90);
                path.AddArc(bounds.X, bounds.Bottom - d, d, d, 90, 90);
                path.CloseFigure();
                return path;
            }
        }
    }
}
