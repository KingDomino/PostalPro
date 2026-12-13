using System;
using System.Threading;
using System.Windows.Forms;

namespace PostalPro
{
    internal static class Program
    {
        [STAThread]
        private static void Main()
        {
            bool createdNew;
            using (var mutex = new Mutex(true, "Local\\PostalPro_DropOffTurbo_SingleInstance", out createdNew))
            {
                if (!createdNew)
                {
                    MessageBox.Show(
                        "PostalPro is already running (check your system tray).",
                        "PostalPro",
                        MessageBoxButtons.OK,
                        MessageBoxIcon.Information);
                    return;
                }

                NativeMethods.SetProcessDPIAware();
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);

                Application.ThreadException += (s, e) =>
                    DiagnosticLogger.Error("Unhandled UI thread exception", e.Exception);
                AppDomain.CurrentDomain.UnhandledException += (s, e) =>
                    DiagnosticLogger.Error("Unhandled domain exception", e.ExceptionObject as Exception);

                try
                {
                    DiagnosticLogger.Info("Starting PostalPro...");
                    var settings = AppSettings.Load();
                    settings.Save();

                    using (var hud = new DropOffHudForm(settings))
                    {
                        // Start hidden in system tray; automatically appears when TFormDropOff opens
                        Application.Run();
                    }
                }
                catch (Exception ex)
                {
                    DiagnosticLogger.Error("Fatal startup error", ex);
                    MessageBox.Show(
                        "PostalPro startup error:\n\n" + ex,
                        "PostalPro Error",
                        MessageBoxButtons.OK,
                        MessageBoxIcon.Error);
                }
            }
        }
    }
}
