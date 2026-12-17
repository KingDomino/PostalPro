using System;
using System.Collections.Generic;
using System.IO;

namespace PostalPro
{
    internal sealed class AppSettings
    {
        public bool AutoSkipEmailReceipt { get; set; }
        public bool FixDropdownOneClick { get; set; }
        public bool HudVisible { get; set; }
        public int HudOffsetX { get; set; }
        public int HudOffsetY { get; set; }
        public bool QuickDropOffButtonVisible { get; set; }
        public int QuickDropOffOffsetX { get; set; }
        public int QuickDropOffOffsetY { get; set; }

        /// <summary>
        /// Optional explicit button caption override for the email receipt dialog
        /// (e.g. "Print", "No", "Skip", "OK") if PostalMate uses a custom button text.
        /// </summary>
        public string EmailDialogButtonOverride { get; set; }

        /// <summary>
        /// Optional explicit form class name override for the email receipt dialog.
        /// </summary>
        public string EmailDialogClassOverride { get; set; }

        /// <summary>
        /// Horizontal fractions (0.0 - 1.0) of TDBGrid where the Carrier dropdown column sits.
        /// Measured on live TFormDropOff TDBGrid (740px): Carrier spans x=419..629 (0.565..0.855).
        /// </summary>
        public double CarrierColumnStartRatio { get; set; }
        public double CarrierColumnEndRatio { get; set; }

        public AppSettings()
        {
            AutoSkipEmailReceipt = true;
            FixDropdownOneClick = true;
            HudVisible = true;
            HudOffsetX = 0;
            HudOffsetY = 0;
            QuickDropOffButtonVisible = true;
            QuickDropOffOffsetX = 0;
            QuickDropOffOffsetY = 0;
            EmailDialogButtonOverride = "";
            EmailDialogClassOverride = "";
            CarrierColumnStartRatio = 0.565;
            CarrierColumnEndRatio = 0.855;
        }

        public static AppSettings Load()
        {
            var s = new AppSettings();
            try
            {
                if (!File.Exists(DiagnosticLogger.SettingsPath)) return s;
                foreach (string rawLine in File.ReadAllLines(DiagnosticLogger.SettingsPath))
                {
                    string line = rawLine.Trim();
                    if (line.Length == 0 || line.StartsWith("#") || line.StartsWith(";")) continue;
                    int eq = line.IndexOf('=');
                    if (eq <= 0) continue;
                    string key = line.Substring(0, eq).Trim();
                    string val = line.Substring(eq + 1).Trim();
                    switch (key)
                    {
                        case "AutoSkipEmailReceipt":
                            bool b1; if (bool.TryParse(val, out b1)) s.AutoSkipEmailReceipt = b1; break;
                        case "FixDropdownOneClick":
                            bool b2; if (bool.TryParse(val, out b2)) s.FixDropdownOneClick = b2; break;
                        case "HudVisible":
                            bool b3; if (bool.TryParse(val, out b3)) s.HudVisible = b3; break;
                        case "HudOffsetX":
                            int ox; if (int.TryParse(val, out ox)) s.HudOffsetX = ox; break;
                        case "HudOffsetY":
                            int oy; if (int.TryParse(val, out oy)) s.HudOffsetY = oy; break;
                        case "QuickDropOffButtonVisible":
                            bool b4; if (bool.TryParse(val, out b4)) s.QuickDropOffButtonVisible = b4; break;
                        case "QuickDropOffOffsetX":
                            int qx; if (int.TryParse(val, out qx)) s.QuickDropOffOffsetX = qx; break;
                        case "QuickDropOffOffsetY":
                            int qy; if (int.TryParse(val, out qy)) s.QuickDropOffOffsetY = qy; break;
                        case "EmailDialogButtonOverride":
                            s.EmailDialogButtonOverride = val; break;
                        case "EmailDialogClassOverride":
                            s.EmailDialogClassOverride = val; break;
                        case "CarrierColumnStartRatio":
                            double r; if (double.TryParse(val, out r) && r >= 0.0 && r <= 0.95) s.CarrierColumnStartRatio = r; break;
                        case "CarrierColumnEndRatio":
                            double r2; if (double.TryParse(val, out r2) && r2 >= 0.1 && r2 <= 1.0) s.CarrierColumnEndRatio = r2; break;
                    }
                }
            }
            catch (Exception ex)
            {
                DiagnosticLogger.Error("Failed loading settings", ex);
            }
            return s;
        }

        public void Save()
        {
            try
            {
                Directory.CreateDirectory(DiagnosticLogger.DataDir);
                var lines = new List<string>
                {
                    "# PostalPro Drop-Off Turbo settings",
                    "AutoSkipEmailReceipt=" + AutoSkipEmailReceipt,
                    "FixDropdownOneClick=" + FixDropdownOneClick,
                    "HudVisible=" + HudVisible,
                    "HudOffsetX=" + HudOffsetX,
                    "HudOffsetY=" + HudOffsetY,
                    "QuickDropOffButtonVisible=" + QuickDropOffButtonVisible,
                    "QuickDropOffOffsetX=" + QuickDropOffOffsetX,
                    "QuickDropOffOffsetY=" + QuickDropOffOffsetY,
                    "EmailDialogButtonOverride=" + (EmailDialogButtonOverride ?? ""),
                    "EmailDialogClassOverride=" + (EmailDialogClassOverride ?? ""),
                    "CarrierColumnStartRatio=" + CarrierColumnStartRatio.ToString("0.000"),
                    "CarrierColumnEndRatio=" + CarrierColumnEndRatio.ToString("0.000")
                };
                File.WriteAllLines(DiagnosticLogger.SettingsPath, lines);
            }
            catch (Exception ex)
            {
                DiagnosticLogger.Error("Failed saving settings", ex);
            }
        }
    }
}
