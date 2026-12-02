using System;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

namespace LyraTray
{
    // One fresh local signaling directory per server launch. No network
    // controls; readiness belongs to the current child and selected mode.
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

        public ReadyMarker ReadReady(uint pid, int port, string mode)
        {
            var marker = Read<ReadyMarker>("ready");
            if (marker != null && (marker.pid != pid || marker.mode != mode
                || marker.port != port))
                throw new InvalidOperationException("Unexpected local launcher readiness marker.");
            if (marker != null)
            {
                if (mode == "compute")
                {
                    string pattern = @"\Ahttp://127\.0\.0\.1:" + port + @"/#[A-Za-z0-9_-]{43}\z";
                    if (marker.owner_url == null || !System.Text.RegularExpressions.Regex.IsMatch(marker.owner_url, pattern))
                        throw new InvalidOperationException("Invalid Compute owner readiness marker.");
                }
                else if (marker.owner_url != null)
                    throw new InvalidOperationException("Unexpected owner URL.");
                // Consume once; keep the ephemeral owner URL only in memory.
                File.Delete(Path.Combine(directory, "ready"));
            }
            return marker;
        }

        public void PublishSettings(bool compute, string address, bool strata, string[] addresses)
        {
            File.WriteAllText(Path.Combine(directory, "settings.json"), json.Serialize(new {
                compute = compute, address = address, start_strata = strata, addresses = addresses
            }), new UTF8Encoding(false));
        }

        public RequestMarker ReadRequest()
        {
            var marker = Read<RequestMarker>("request.json");
            if (marker != null && (marker.id == null ||
                !System.Text.RegularExpressions.Regex.IsMatch(marker.id, @"\A[A-Za-z0-9_-]{43}\z") ||
                marker.command == null))
                throw new InvalidDataException("Invalid dashboard request marker.");
            return marker;
        }

        public void FinishRequest(string id, string status)
        {
            string path = Path.Combine(directory, "result.json");
            string temp = path + "." + Guid.NewGuid().ToString("N");
            try
            {
                File.WriteAllText(temp, json.Serialize(new { id = id, status = status }), new UTF8Encoding(false));
                if (File.Exists(path)) File.Replace(temp, path, null);
                else File.Move(temp, path);
                File.Delete(Path.Combine(directory, "request.json"));
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }

        public sealed class RequestMarker
        {
            public string id { get; set; }
            public CommandMarker command { get; set; }
        }

        public sealed class CommandMarker
        {
            public string action { get; set; }
            public bool compute { get; set; }
            public string address { get; set; }
            public bool start_strata { get; set; }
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
            public string owner_url { get; set; }
        }

    }
}
