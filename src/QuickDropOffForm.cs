using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;

namespace PostalPro
{
    /// <summary>
    /// Compact, non-activating floating "Drop-Off" launcher button docked into the empty
    /// gray margin of active PostalMate shipping screens so staff can jump into Drop-Off
    /// mid-shipment without canceling the current package.
    /// </summary>
    internal sealed class QuickDropOffForm : Form
    {
        private readonly AppSettings _settings;
        private readonly Action _onTriggerDropOff;

        private bool _hovered;
        private bool _mouseDown;
        private bool _dragging;
        private Point _mouseDownScreen;
        private int _dragStartOffX;
        private int _dragStartOffY;

        private static readonly Color BgDark = Color.FromArgb(20, 24, 33);
        private static readonly Color BtnNormal = Color.FromArgb(16, 148, 96);
        private static readonly Color BtnHover = Color.FromArgb(20, 175, 114);
        private static readonly Color BtnPressed = Color.FromArgb(13, 122, 79);
        private static readonly Color BorderSubtle = Color.FromArgb(52, 62, 82);
        private static readonly Color TextLight = Color.FromArgb(241, 245, 249);
        private static readonly Color TextSubtle = Color.FromArgb(215, 245, 232);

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

        public QuickDropOffForm(AppSettings settings, Action onTriggerDropOff)
        {
            _settings = settings;
            _onTriggerDropOff = onTriggerDropOff;

            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            ShowInTaskbar = false;
            TopMost = true;
            DoubleBuffered = true;
            BackColor = BgDark;
            Size = new Size(124, 62);
            Cursor = Cursors.Hand;

            // Ensure handle exists immediately so handle checks work while hidden
            var unusedHandle = Handle;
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

        public void SyncForShippingScreen(DropOffControls c, bool shouldShow)
        {
            if (!shouldShow)
            {
                if (Visible) Hide();
                return;
            }

            PositionInGrayMargin(c);

            if (!Visible)
            {
                Show();
                NativeMethods.SetWindowPos(
                    Handle, NativeMethods.HWND_TOPMOST, Left, Top, Width, Height,
                    NativeMethods.SWP_NOACTIVATE | NativeMethods.SWP_SHOWWINDOW);
            }
        }

        private void PositionInGrayMargin(DropOffControls c)
        {
            if (_dragging) return;

            NativeMethods.RECT formRect;
            if (!NativeMethods.GetWindowRect(c.ActiveShipWindow, out formRect)) return;

            int targetX;
            int targetY;

            NativeMethods.RECT contentRect;
            if (c.ActiveShipContentPanel != IntPtr.Zero &&
                NativeMethods.GetWindowRect(c.ActiveShipContentPanel, out contentRect))
            {
                int leftMargin = contentRect.Left - formRect.Left;
                int rightMargin = formRect.Right - contentRect.Right;

                if (leftMargin >= Width + 10)
                {
                    // Center horizontally inside the left gray margin, aligned cleanly near the top of the workspace
                    targetX = formRect.Left + (leftMargin - Width) / 2 + _settings.QuickDropOffOffsetX;
                    targetY = contentRect.Top + 18 + _settings.QuickDropOffOffsetY;
                }
                else if (rightMargin >= Width + 10)
                {
                    targetX = contentRect.Right + (rightMargin - Width) / 2 + _settings.QuickDropOffOffsetX;
                    targetY = contentRect.Top + 18 + _settings.QuickDropOffOffsetY;
                }
                else
                {
                    // Narrow window fallback: bottom-left footer gray area
                    targetX = formRect.Left + 18 + _settings.QuickDropOffOffsetX;
                    targetY = formRect.Bottom - Height - 18 + _settings.QuickDropOffOffsetY;
                }
            }
            else
            {
                targetX = formRect.Left + 12 + _settings.QuickDropOffOffsetX;
                targetY = formRect.Top + 88 + _settings.QuickDropOffOffsetY;
            }

            if (Left != targetX || Top != targetY)
            {
                SetBounds(targetX, targetY, Width, Height);
            }
        }

        protected override void OnMouseEnter(EventArgs e)
        {
            _hovered = true;
            Invalidate();
            base.OnMouseEnter(e);
        }

        protected override void OnMouseLeave(EventArgs e)
        {
            _hovered = false;
            if (!_dragging) _mouseDown = false;
            Invalidate();
            base.OnMouseLeave(e);
        }

        protected override void OnMouseDown(MouseEventArgs e)
        {
            if (e.Button == MouseButtons.Left)
            {
                _mouseDown = true;
                _dragging = false;
                _mouseDownScreen = Cursor.Position;
                _dragStartOffX = _settings.QuickDropOffOffsetX;
                _dragStartOffY = _settings.QuickDropOffOffsetY;
                Capture = true;
                Invalidate();
            }
            base.OnMouseDown(e);
        }

        protected override void OnMouseMove(MouseEventArgs e)
        {
            if (_mouseDown)
            {
                var cur = Cursor.Position;
                int dx = cur.X - _mouseDownScreen.X;
                int dy = cur.Y - _mouseDownScreen.Y;
                if (!_dragging && (Math.Abs(dx) > 5 || Math.Abs(dy) > 5))
                {
                    _dragging = true;
                    Cursor = Cursors.SizeAll;
                }
                if (_dragging)
                {
                    int newOffX = _dragStartOffX + dx;
                    int newOffY = _dragStartOffY + dy;
                    int stepX = newOffX - _settings.QuickDropOffOffsetX;
                    int stepY = newOffY - _settings.QuickDropOffOffsetY;
                    _settings.QuickDropOffOffsetX = newOffX;
                    _settings.QuickDropOffOffsetY = newOffY;
                    Location = new Point(Left + stepX, Top + stepY);
                }
            }
            base.OnMouseMove(e);
        }

        protected override void OnMouseUp(MouseEventArgs e)
        {
            if (e.Button == MouseButtons.Left && _mouseDown)
            {
                bool wasDrag = _dragging;
                bool inside = ClientRectangle.Contains(e.Location);
                _mouseDown = false;
                _dragging = false;
                Capture = false;
                Cursor = Cursors.Hand;
                Invalidate();

                if (wasDrag)
                {
                    _settings.Save();
                }
                else if (inside && _onTriggerDropOff != null)
                {
                    _onTriggerDropOff();
                }
            }
            base.OnMouseUp(e);
        }

        protected override void OnPaint(PaintEventArgs e)
        {
            base.OnPaint(e);
            var g = e.Graphics;
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = System.Drawing.Text.TextRenderingHint.ClearTypeGridFit;

            // Outer frame
            using (var framePen = new Pen(BorderSubtle, 1.5f))
            {
                g.DrawRectangle(framePen, 0, 0, Width - 1, Height - 1);
            }

            // Tiny top drag-grip dots
            using (var dotBrush = new SolidBrush(Color.FromArgb(95, 112, 138)))
            {
                int startX = (Width - 26) / 2;
                for (int i = 0; i < 4; i++)
                {
                    g.FillEllipse(dotBrush, startX + i * 8, 4, 3, 3);
                }
            }

            // Inner action pill
            var btnRect = new Rectangle(6, 11, Width - 12, Height - 17);
            Color fill = _mouseDown && !_dragging
                ? BtnPressed
                : (_hovered ? BtnHover : BtnNormal);

            using (var path = RoundedRect(btnRect, 6))
            using (var bgBrush = new SolidBrush(fill))
            using (var borderPen = new Pen(Color.FromArgb(80, 255, 255, 255), 1f))
            {
                g.FillPath(bgBrush, path);
                g.DrawPath(borderPen, path);
            }

            using (var titleFont = new Font("Segoe UI", 9.5f, FontStyle.Bold))
            using (var keyFont = new Font("Segoe UI", 7.5f, FontStyle.Regular))
            using (var titleBrush = new SolidBrush(TextLight))
            using (var keyBrush = new SolidBrush(TextSubtle))
            {
                var sf = new StringFormat
                {
                    Alignment = StringAlignment.Center,
                    LineAlignment = StringAlignment.Center
                };
                g.DrawString("Drop-Off", titleFont, titleBrush,
                    new RectangleF(btnRect.X + 2, btnRect.Y + 2, btnRect.Width - 4, btnRect.Height * 0.56f), sf);
                g.DrawString("Ctrl+Shift+D", keyFont, keyBrush,
                    new RectangleF(btnRect.X + 2, btnRect.Y + btnRect.Height * 0.50f, btnRect.Width - 4, btnRect.Height * 0.45f), sf);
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
