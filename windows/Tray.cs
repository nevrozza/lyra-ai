using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Net.NetworkInformation;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;

namespace LyraTray
{
    public sealed class Session : ApplicationContext
    {
        private const int OllamaPort = 11434;
        private const string AgentBinary = "lyra-agent";
        private static readonly Regex ValidModel = new Regex(@"\A[A-Za-z0-9][A-Za-z0-9._:/-]*\z");

        private readonly string root, requestedModel, logs, piDirectory, dashboard;
        private readonly int port;
        private readonly string lanSettings;
        private readonly string lanIp;
        private readonly string startupDirectory, target, revision;
        private ProcessJob job;
        private readonly System.Windows.Forms.Timer timer;
        private readonly HttpClient http;
        private readonly JavaScriptSerializer json = new JavaScriptSerializer();
        private readonly List<StreamReader> startupLogs = new List<StreamReader>();
        private readonly char[] logBuffer = new char[16384];
        private NotifyIcon icon;
        private EventWaitHandle dashboardActivation;
        private Icon trayImage;
        private ContextMenuStrip menu;
        private ToolStripItem updateItem, quitItem, modeStatus, computeItem, normalItem;
        private ToolStripMenuItem lanMenu;
        private string supervisorDirectory;
        private bool computeMode, switching, checkingUpdate;
        private Exception startupError;
        private ProcessJob.Child build, lyra;
        private Task<string> probe;
        private Stage stage = Stage.Building;
        private long deadline;
        private bool stopped;
        private bool quitting;
        private bool openingDashboard;
        private bool dashboardOpened;
        private long lastDashboardLaunch;
        private string waitingFor;

        private enum Stage { Building, WaitingForPort, StartingLyra, Ready, Offline }

        public static void Run(string root, string cargo, string model, int port, string startupDirectory, string target, string revision)
        {
            if (port == OllamaPort || port == 8788) throw new ArgumentException("Dashboard port must differ from Ollama (11434) and Compute-only (8788).");
            using (var singleInstance = new Mutex(false, @"Local\LyraAI.Tray"))
            {
                bool owned;
                try { owned = singleInstance.WaitOne(0); }
                catch (AbandonedMutexException) { owned = true; }
                if (!owned)
                {
                    throw new InvalidOperationException("Another Lyra startup process is still active.");
                }
                try
                {
                    Application.EnableVisualStyles();
                    File.WriteAllText(Path.Combine(startupDirectory, "worker-started"), "");
                    using (var session = new Session(root, cargo, model, port, startupDirectory, target, revision))
                    {
                        Application.Run(session);
                        if (session.startupError != null) throw new InvalidOperationException(session.startupError.Message, session.startupError);
                    }
                }
                finally { singleInstance.ReleaseMutex(); }
            }
        }

        private Session(string root, string cargo, string model, int port, string startupDirectory, string target, string revision)
        {
            this.root = root;
            this.port = port;
            this.startupDirectory = startupDirectory;
            this.target = target;
            this.revision = revision;
            requestedModel = model;
            dashboard = "http://127.0.0.1:" + port + "/";
            var local = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "LyraAI");
            lanSettings = Path.Combine(local, "lan-ip.txt");
            lanIp = File.Exists(lanSettings) ? File.ReadAllText(lanSettings).Trim() : "";
            logs = Path.Combine(local, "logs");
            piDirectory = Path.Combine(local, "pi-agent");
            Directory.CreateDirectory(logs);

            job = new ProcessJob();
            http = new HttpClient(new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false }) { Timeout = TimeSpan.FromSeconds(1) };
            timer = new System.Windows.Forms.Timer { Interval = 350 };
            timer.Tick += OnTick;

            try
            {
                Console.WriteLine("Building Lyra in release mode...");
                build = job.Start(cargo, "build --release --locked --bin " + AgentBinary +
                    " --target-dir \"" + target + "\"", root, Log("build"));
                FollowLog("build");
                timer.Start();
            }
            catch
            {
                Dispose();
                throw;
            }
        }

        private void ShowTray()
        {
            menu = new ContextMenuStrip();
            modeStatus = menu.Items.Add("Lyra status");
            modeStatus.Enabled = false;
            computeItem = menu.Items.Add("Start Compute-only", null, async delegate { await SwitchModeAsync(true); });
            normalItem = menu.Items.Add("Return to ordinary dashboard", null, async delegate { await SwitchModeAsync(false); });
            menu.Items.Add("Open logs folder", null, delegate {
                using (Process.Start(new ProcessStartInfo(logs) { UseShellExecute = true })) { }
            });
            menu.Items.Add(new ToolStripSeparator());
            lanMenu = new ToolStripMenuItem("LAN telemetry (restart required)");
            lanMenu.DropDownItems.Add("Disabled", null, delegate { SaveLanIp(""); });
            foreach (var address in NetworkInterface.GetAllNetworkInterfaces()
                .Where(n => n.OperationalStatus == OperationalStatus.Up)
                .SelectMany(n => n.GetIPProperties().UnicastAddresses)
                .Select(a => a.Address)
                .Where(a => a.AddressFamily == System.Net.Sockets.AddressFamily.InterNetwork)
                .Select(a => a.ToString()).Distinct()
                .Where(a => IsPrivateIPv4(a)))
            {
                string ip = address;
                var item = new ToolStripMenuItem(ip) { Checked = ip == lanIp };
                item.Click += delegate { SaveLanIp(ip); };
                lanMenu.DropDownItems.Add(item);
            }
            menu.Items.Add(lanMenu);
            if (IsPrivateIPv4(lanIp))
            {
                string url = "http://" + lanIp + ":" + port;
                lanMenu.DropDownItems.Add("Copy LAN telemetry URL", null, delegate { Clipboard.SetText(url + "/metrics"); });
            }
            updateItem = menu.Items.Add("Update && Restart", null, async delegate { await UpdateAndRestartAsync(); });
            quitItem = menu.Items.Add("Quit", null, async delegate { await QuitAsync(); });
            trayImage = new Icon(Path.Combine(root, "assets", "lyra.ico"));
            icon = new NotifyIcon { Icon = trayImage, Text = "Lyra AI: open dashboard", ContextMenuStrip = menu };
            icon.MouseClick += delegate(object sender, MouseEventArgs click)
            {
                if (click.Button == MouseButtons.Left) OpenDashboard();
            };
            icon.Visible = true;
            RefreshTray();
        }

        private static bool IsPrivateIPv4(string value)
        {
            System.Net.IPAddress address;
            if (!System.Net.IPAddress.TryParse(value, out address) ||
                address.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork) return false;
            var b = address.GetAddressBytes();
            return b[0] == 10 || (b[0] == 172 && b[1] >= 16 && b[1] <= 31) || (b[0] == 192 && b[1] == 168);
        }

        private void SaveLanIp(string ip)
        {
            if (ip != "" && MessageBox.Show(
                "LAN telemetry has no authentication. Anyone who can reach the port can read permitted telemetry. Enable only on a trusted network. Configure Windows Firewall to restrict clients.",
                "Lyra AI", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
            try
            {
                File.WriteAllText(lanSettings, ip);
                MessageBox.Show("Setting saved. Quit Lyra and start it again to apply.", "Lyra AI");
            }
            catch (Exception error) { MessageBox.Show(error.Message, "Lyra AI"); }
        }

        private async Task UpdateAndRestartAsync()
        {
            if (stopped || quitting || switching || checkingUpdate || computeMode || stage != Stage.Ready) return;
            checkingUpdate = true;
            updateItem.Text = "Checking for updates...";
            RefreshTray();
            string resultPath = Path.Combine(startupDirectory, "update-" + Guid.NewGuid().ToString("N") + ".txt");
            try
            {
                ProcessStartInfo startInfo;
                using (var current = Process.GetCurrentProcess())
                {
                    string arguments = "-NoProfile -NonInteractive -STA -ExecutionPolicy Bypass -File \"" +
                        Path.Combine(root, "Start-Lyra.ps1") + "\" -UpdateAndRestart -PreviousWorkerId " + current.Id +
                        " -Port " + port + " -BuildDirectory \"" + target + "\" -UpdateResult \"" + resultPath + "\"";
                    if (!string.IsNullOrEmpty(revision)) arguments += " -RunningRevision " + revision;
                    if (!string.IsNullOrEmpty(requestedModel)) arguments += " -Model \"" + requestedModel + "\"";
                    startInfo = new ProcessStartInfo(current.MainModule.FileName, arguments)
                    {
                        UseShellExecute = false,
                        CreateNoWindow = true,
                        WorkingDirectory = Path.GetDirectoryName(target)
                    };
                }
                using (var updater = Process.Start(startInfo))
                {
                    if (updater == null) throw new InvalidOperationException("Could not start the Lyra updater.");
                    while (!File.Exists(resultPath) && !updater.HasExited && !stopped) await Task.Delay(150);
                    if (stopped) return;
                    if (!File.Exists(resultPath)) throw new InvalidOperationException("Lyra update check exited without a result.");
                }
                string[] result = File.ReadAllLines(resultPath);
                string status = result.Length == 0 ? "" : result[0];
                if (status == "restart")
                {
                    await QuitAsync();
                    return;
                }
                if (status != "current")
                    throw new InvalidOperationException(result.Length > 1 ? result[1] : "Could not check for Lyra updates.");
                icon.ShowBalloonTip(3500, "Lyra AI", "Lyra is up to date.", ToolTipIcon.Info);
            }
            catch (Exception error)
            {
                if (!stopped) icon.ShowBalloonTip(6000, "Lyra AI update", error.Message, ToolTipIcon.Error);
            }
            finally
            {
                try { File.Delete(resultPath); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
                if (!stopped)
                {
                    checkingUpdate = false;
                    updateItem.Text = "Update && Restart";
                    RefreshTray();
                }
            }
        }

        private void OnTick(object sender, EventArgs args)
        {
            try
            {
                if (switching || quitting || stopped) return;
                PrintLogs();
                if (stage == Stage.Offline) {
                    if (dashboardActivation != null && dashboardActivation.WaitOne(0)) OpenDashboard();
                    return;
                }
                if (stage == Stage.Building)
                {
                    if (build.Running) return;
                    uint exitCode = build.ExitCode;
                    build.Dispose();
                    build = null;
                    if (exitCode != 0) throw new InvalidOperationException("Cargo build failed (exit code " + exitCode + "). See " + Log("build"));
                    Console.WriteLine("Build finished.");
                    BeginProbe(Stage.WaitingForPort);
                }

                if (stage == Stage.WaitingForPort)
                {
                    var listeners = IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners();
                    if (listeners.Any(endpoint => endpoint.Port == port))
                    {
                        string blocked = "Dashboard port " + port + " is in use. Stop the other server or relaunch with -Port.";
                        if (Stopwatch.GetTimestamp() >= deadline) throw new InvalidOperationException(blocked);
                        if (waitingFor != blocked) Console.WriteLine(blocked);
                        waitingFor = blocked;
                        timer.Interval = 1000;
                        return;
                    }
                    waitingFor = null;
                    StartChild(false);
                }

                CheckAlive(lyra, computeMode ? "Compute-only" : "Lyra", Log(computeMode ? "compute" : "lyra"));
                if (stage == Stage.StartingLyra)
                {
                    if (!ChildReady()) return;
                    if (!computeMode && ReadWhenReady(dashboard) == null) return;
                    PrintLogs(drain: true);
                    StopFollowingLogs();
                    stage = Stage.Ready;
                    timer.Interval = 2000;
                    bool firstStart = icon == null;
                    if (firstStart)
                    {
                        ShowTray();
                        dashboardActivation = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\LyraAI.Activate");
                        File.WriteAllText(Path.Combine(startupDirectory, "ready"), "");
                    }
                    Console.WriteLine(computeMode ? "Compute-only local MCP ready on 127.0.0.1:8788; tunnel not verified." : "Ready: " + dashboard);
                    RefreshTray();
                    if (computeMode)
                        icon.ShowBalloonTip(4500, "Lyra AI", "Compute-only local MCP ready. Verify the tunnel from your laptop.", ToolTipIcon.Info);
                    else
                        OpenDashboard(installedOnly: firstStart);
                }
                if (!openingDashboard && dashboardActivation != null && dashboardActivation.WaitOne(0)) OpenDashboard();
            }
            catch (Exception error)
            {
                if (icon == null)
                {
                    startupError = error;
                    ExitThread();
                }
                else
                {
                    // A failed Compute-only launch must not silently expose
                    // the ordinary server. Keep the local tray available.
                    StopFollowingLogs();
                    job.Dispose();
                    // Retain the old child handle until the next stop/retry
                    // has verified that it actually exited.
                    stage = Stage.Offline;
                    RefreshTray();
                    icon.ShowBalloonTip(7000, "Lyra AI: stopped", error.Message, ToolTipIcon.Error);
                }
            }
        }

        private void RefreshTray()
        {
            if (icon == null) return;
            bool available = !stopped && !quitting && !switching && !checkingUpdate;
            bool idle = stage == Stage.Ready || stage == Stage.Offline;
            string label = switching ? "Switching mode..." :
                stage == Stage.Offline ? "Stopped (no server)" :
                stage == Stage.StartingLyra ? "Starting " + (computeMode ? "Compute-only" : "dashboard") + "..." :
                computeMode ? "Compute-only: local MCP ready" : "Ordinary dashboard";
            modeStatus.Text = label;
            icon.Text = "Lyra AI: " + label;
            computeItem.Enabled = available && idle && (stage == Stage.Offline || !computeMode);
            normalItem.Enabled = available && idle && (stage == Stage.Offline || computeMode);
            lanMenu.Enabled = available && stage == Stage.Ready && !computeMode;
            updateItem.Enabled = available && stage == Stage.Ready && !computeMode;
            quitItem.Enabled = available;
        }

        private string Executable { get { return Path.Combine(target, "release", AgentBinary + ".exe"); } }

        private void StartChild(bool compute)
        {
            if (lyra != null) throw new InvalidOperationException("Previous Lyra process has not been released.");
            computeMode = compute;
            supervisorDirectory = Path.Combine(startupDirectory, "child-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(supervisorDirectory);
            string model = PreferredModel();
            string modelArgument = string.IsNullOrEmpty(model) ? "" : " --model \"" + model + "\"";
            string arguments = compute ? "--compute-saved" : "--port " + port +
                (IsPrivateIPv4(lanIp) ? " --lan-ip " + lanIp : "");
            arguments += modelArgument + " --pi-agent-dir \"" + piDirectory + "\"" +
                " --startup-log \"" + Path.Combine(startupDirectory, "startup.log") + "\"" +
                " --internal-supervisor-dir \"" + supervisorDirectory + "\"";
            Console.WriteLine("Starting " + (compute ? "Compute-only" : "Lyra dashboard") + "...");
            lyra = job.Start(Executable, arguments, root, Log(compute ? "compute" : "lyra"));
            FollowLog(compute ? "compute" : "lyra");
            dashboardOpened = false;
            lastDashboardLaunch = 0;
            BeginProbe(Stage.StartingLyra);
            RefreshTray();
        }

        private bool ChildReady()
        {
            if (Stopwatch.GetTimestamp() >= deadline)
                throw new TimeoutException("Lyra startup timed out. Logs: " + logs);
            string marker = Path.Combine(supervisorDirectory, "ready");
            if (!File.Exists(marker)) return false;
            var ready = json.Deserialize<ReadyMarker>(File.ReadAllText(marker));
            if (ready == null || ready.pid != lyra.Id || ready.mode != (computeMode ? "compute" : "dashboard")
                || ready.port != (computeMode ? 8788 : port))
                throw new InvalidOperationException("Unexpected local launcher readiness marker.");
            return lyra.Running;
        }

        private static async Task<bool> WaitForExitAsync(ProcessJob.Child child, int seconds)
        {
            long until = Stopwatch.GetTimestamp() + seconds * Stopwatch.Frequency;
            while (child.Running && Stopwatch.GetTimestamp() < until) await Task.Delay(150);
            return !child.Running;
        }

        private async Task StopChildAsync()
        {
            var child = lyra;
            StopFollowingLogs();
            if (child != null && child.Running)
            {
                try { File.WriteAllText(Path.Combine(supervisorDirectory, "stop"), ""); }
                catch (Exception error) { Console.WriteLine("Could not request graceful stop: " + error.Message); }
                await WaitForExitAsync(child, 8);
            }
            // Close the entire old job before creating another server. This
            // also terminates remaining SSH/engine/worker descendants.
            job.Dispose();
            if (child != null)
            {
                if (!await WaitForExitAsync(child, 5))
                    throw new InvalidOperationException("Previous Lyra process did not exit; refusing to start another mode.");
                child.Dispose();
                lyra = null;
            }
        }

        private async Task SwitchModeAsync(bool compute)
        {
            if (stopped || quitting || switching || checkingUpdate || openingDashboard ||
                (stage != Stage.Ready && stage != Stage.Offline) ||
                (stage == Stage.Ready && computeMode == compute)) return;
            if (MessageBox.Show(compute ?
                "Switch to the saved protected Compute-only profile? The ordinary dashboard will close. Active local jobs may be interrupted; saved compute tasks may resume. Only the local tray can switch back." :
                "Return to ordinary Lyra? Compute-only and its managed tunnel will stop. Active remote jobs may be interrupted; inspect the workspace before retrying.",
                "Lyra AI", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
            switching = true;
            RefreshTray();
            bool stoppingOld = false;
            try
            {
                if (compute)
                {
                    // Run a fixed local validation command, with no arbitrary
                    // arguments or shell. Keep the old server if it fails.
                    using (var validationJob = new ProcessJob())
                    using (var validation = validationJob.Start(Executable, "--check-compute-profile", root, Log("compute-preflight")))
                    {
                        if (!await WaitForExitAsync(validation, 100))
                            throw new TimeoutException("Compute profile check timed out. See " + Log("compute-preflight"));
                        if (validation.ExitCode != 0)
                            throw new InvalidOperationException("Compute profile or Node check failed. See " + Log("compute-preflight"));
                    }
                }
                stoppingOld = true;
                await StopChildAsync();
                stage = Stage.Offline;
                job = new ProcessJob();
                StartChild(compute);
            }
            catch (Exception error)
            {
                if (stoppingOld)
                {
                    job.Dispose();
                    stage = Stage.Offline;
                }
                MessageBox.Show(error.Message, "Lyra AI", MessageBoxButtons.OK, MessageBoxIcon.Error);
            }
            finally
            {
                switching = false;
                RefreshTray();
            }
        }

        private string PreferredModel()
        {
            string desired = requestedModel;
            var original = Environment.GetEnvironmentVariable("PI_CODING_AGENT_DIR");
            if (string.IsNullOrWhiteSpace(original)) original = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".pi", "agent");
            if (string.IsNullOrWhiteSpace(desired))
            {
                var settings = Path.Combine(original, "settings.json");
                if (File.Exists(settings))
                {
                    try
                    {
                        var config = json.Deserialize<PiSettings>(File.ReadAllText(settings));
                        if (config != null) desired = config.defaultModel;
                    }
                    catch (ArgumentException) { /* Pi may have a config this launcher cannot read. */ }
                    catch (InvalidOperationException) { /* Use an installed model below. */ }
                }
            }
            return !string.IsNullOrEmpty(desired) && ValidModel.IsMatch(desired) ? desired : null;
        }

        private string Log(string name) { return Path.Combine(logs, name + ".log"); }

        private void FollowLog(string name)
        {
            var file = new FileStream(Log(name), FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            startupLogs.Add(new StreamReader(file, Encoding.UTF8));
        }

        private void PrintLogs(bool drain = false)
        {
            foreach (var log in startupLogs)
            {
                int count;
                do
                {
                    count = log.Read(logBuffer, 0, logBuffer.Length);
                    if (count > 0) Console.Write(logBuffer, 0, count);
                } while (drain && count == logBuffer.Length);
            }
        }

        private void StopFollowingLogs()
        {
            foreach (var log in startupLogs) log.Dispose();
            startupLogs.Clear();
        }

        private static void CheckAlive(ProcessJob.Child child, string name, string log)
        {
            if (!child.Running) throw new InvalidOperationException(name + " exited (code " + child.ExitCode + "). See " + log);
        }

        private void BeginProbe(Stage next)
        {
            stage = next;
            probe = null;
            deadline = Stopwatch.GetTimestamp() + 60 * Stopwatch.Frequency;
            timer.Interval = 350;
        }

        private string ReadWhenReady(string url)
        {
            if (Stopwatch.GetTimestamp() >= deadline)
                throw new TimeoutException("Startup timed out at " + url + ". Logs: " + logs);
            if (probe == null)
            {
                probe = http.GetStringAsync(url);
                return null;
            }
            if (!probe.IsCompleted) return null;
            var completed = probe;
            probe = null;
            return completed.Status == TaskStatus.RanToCompletion ? completed.Result : ObserveFailure(completed);
        }

        private static string ObserveFailure(Task task)
        {
            if (task.Exception != null) task.Exception.Handle(error => true);
            return null;
        }

        private async void OpenDashboard(bool installedOnly = false)
        {
            if (openingDashboard || quitting || switching || checkingUpdate) return;
            if (computeMode || stage != Stage.Ready) {
                if (icon != null) icon.ShowBalloonTip(4000, "Lyra AI", computeMode && stage == Stage.Ready
                    ? "Compute-only is running. Use the tray menu to return to the dashboard." : "No ordinary dashboard is running. Use the tray menu.", ToolTipIcon.Info);
                return;
            }
            if (lastDashboardLaunch != 0 && Stopwatch.GetTimestamp() - lastDashboardLaunch < 2 * Stopwatch.Frequency) return;
            openingDashboard = true;
            try
            {
                string appName = InstalledDashboard.AppName(dashboard);
                IntPtr window = await Task.Run(() => InstalledDashboard.FindWindow(appName));
                if (stopped || quitting || switching || computeMode || stage != Stage.Ready) return;
                bool installedDashboard = window != IntPtr.Zero;
                if (installedOnly && installedDashboard) return;
                if (!installedDashboard)
                {
                    bool launched = await Task.Run(() => InstalledDashboard.TryLaunch(appName));
                    if (stopped || quitting || switching || computeMode || stage != Stage.Ready) return;
                    if (launched)
                    {
                        dashboardOpened = true;
                        lastDashboardLaunch = Stopwatch.GetTimestamp();
                        return;
                    }
                    if (installedOnly) return;
                    window = await Task.Run(() => BrowserTab.SelectExisting());
                }
                if (stopped || quitting || switching || computeMode || stage != Stage.Ready) return;
                if (window != IntPtr.Zero)
                {
                    BrowserTab.Activate(window);
                    if (!dashboardOpened)
                    {
                        await Task.Delay(120);
                        if (!stopped && !quitting && !switching && !computeMode && stage == Stage.Ready) dashboardOpened = BrowserTab.RefreshOnFirstOpen(window, installedDashboard);
                    }
                    return;
                }
                using (Process.Start(new ProcessStartInfo(dashboard) { UseShellExecute = true })) { }
                dashboardOpened = true;
                lastDashboardLaunch = Stopwatch.GetTimestamp();
            }
            catch (Exception error)
            {
                if (!stopped) icon.ShowBalloonTip(5000, "Lyra AI", error.Message, ToolTipIcon.Error);
            }
            finally { openingDashboard = false; }
        }

        private async Task QuitAsync()
        {
            if (quitting || stopped) return;
            quitting = true;
            timer.Stop();
            try { await StopChildAsync(); }
            catch (Exception error) { Console.WriteLine("Lyra shutdown: " + error.Message); }
            finally { ExitThread(); }
        }

        protected override void ExitThreadCore()
        {
            Stop();
            base.ExitThreadCore();
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing) Stop();
            base.Dispose(disposing);
        }

        private void Stop()
        {
            if (stopped) return;
            stopped = true;
            timer.Stop();
            StopFollowingLogs();
            job.Dispose();
            if (dashboardActivation != null) dashboardActivation.Dispose();
            if (build != null) build.Dispose();
            if (lyra != null) lyra.Dispose();
            http.Dispose();
            if (icon != null) { icon.Visible = false; icon.Dispose(); }
            if (trayImage != null) trayImage.Dispose();
            if (menu != null) menu.Dispose();
            timer.Dispose();
        }

        public sealed class ReadyMarker { public uint pid { get; set; } public string mode { get; set; } public int port { get; set; } }
        public sealed class PiSettings { public string defaultModel { get; set; } }
    }
}
