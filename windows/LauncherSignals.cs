using System;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace LyraTray
{
    // One fresh local signaling directory per server launch. No network
    // controls; readiness belongs to the ordinary dashboard child only.
    internal sealed class LauncherSignals
    {
        private readonly string directory;
        private readonly JavaScriptSerializer json = new JavaScriptSerializer();
        public string DirectoryPath { get { return directory; } }

        public LauncherSignals(string startupDirectory)
        {
            directory = Path.Combine(startupDirectory, "child-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(directory);
        }

        private T Read<T>(string name) where T : class
        {
            string path = Path.Combine(directory, name);
            if (!File.Exists(path)) return null;
            using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            {
                if (stream.Length > 4096) throw new InvalidDataException("Invalid launcher marker: " + name);
                using (var reader = new StreamReader(stream, Encoding.UTF8))
                    return json.Deserialize<T>(reader.ReadToEnd());
            }
        }

        public ReadyMarker ReadReady(uint pid, int port)
        {
            var marker = Read<ReadyMarker>("ready");
            if (marker != null && (marker.pid != pid || marker.mode != "dashboard"
                || marker.port != port))
                throw new InvalidOperationException("Unexpected local launcher readiness marker.");
            return marker;
        }

        public void RequestStop()
        {
            File.WriteAllText(Path.Combine(directory, "stop"), "");
        }

        public sealed class ReadyMarker
        {
            public uint pid { get; set; }
            public string mode { get; set; }
            public int port { get; set; }
        }

    }
}
