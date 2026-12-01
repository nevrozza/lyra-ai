using System;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace LyraTray
{
    // One fresh local signaling directory per server launch. No network
    // controls; a tunnel status is diagnostic, never evidence of readiness.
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

        public ReadyMarker ReadReady(uint pid, bool compute, int port)
        {
            var marker = Read<ReadyMarker>("ready");
            if (marker != null && (marker.pid != pid || marker.mode != (compute ? "compute" : "dashboard")
                || marker.port != port))
                throw new InvalidOperationException("Unexpected local launcher readiness marker.");
            return marker;
        }

        public string TunnelLabel(uint pid)
        {
            try
            {
                var marker = Read<TunnelMarker>("tunnel-status");
                if (marker != null && marker.pid == pid)
                {
                    if (marker.state == "process_active") return "SSH: process active (unverified)";
                    if (marker.state == "retrying") return "SSH: reconnecting (attempt " + marker.attempt + ")";
                }
            }
            catch (Exception) { /* Status is best-effort, never readiness. */ }
            return "SSH: status unavailable";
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
            public bool managed_tunnel { get; set; }
        }

        public sealed class TunnelMarker
        {
            public uint pid { get; set; }
            public string state { get; set; }
            public ulong attempt { get; set; }
        }
    }
}
