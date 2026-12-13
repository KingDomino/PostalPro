using System;
using System.IO;

namespace PostalPro
{
    internal static class DiagnosticLogger
    {
        private static readonly object Sync = new object();
        public static readonly string DataDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "PostalPro");
        public static readonly string LogPath = Path.Combine(DataDir, "postalpro.log");
        public static readonly string SettingsPath = Path.Combine(DataDir, "settings.ini");

        public static void Info(string message)
        {
            Write("INFO", message);
        }

        public static void Warn(string message)
        {
            Write("WARN", message);
        }

        public static void Error(string message, Exception ex = null)
        {
            Write("ERR ", ex == null ? message : message + " :: " + ex.Message);
        }

        private static void Write(string level, string message)
        {
            try
            {
                lock (Sync)
                {
                    Directory.CreateDirectory(DataDir);
                    string line = string.Format("[{0:yyyy-MM-dd HH:mm:ss.fff}] [{1}] {2}{3}",
                        DateTime.Now, level, message, Environment.NewLine);
                    File.AppendAllText(LogPath, line);
                }
            }
            catch
            {
                // Never crash app due to logging
            }
        }
    }
}
