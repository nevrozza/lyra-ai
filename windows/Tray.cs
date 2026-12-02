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
        private const int ComputePort = 8789, ComputeUiPort = 8790;
        private const string AgentBinary = "lyra-agent";
        private const string LauncherKey = @"Software\LyraAI\Launcher";
        private static readonly Regex ValidModel = new Regex(@"\A[A-Za-z0-9][A-Za-z0-9._:/-]*\z");

        private readonly string root, requestedModel, logs, piDirectory, localData;
        private bool compute, startStrata, installRuntime, hasReachedReady;
        private string computeAddress, ownerUrl;
        private LauncherSignals.ReadyMarker readyMarker;
        private int DashboardPort { get { return compute ? ComputeUiPort : port; } }
        private string dashboard { get { return "http://127.0.0.1:" + DashboardPort + "/"; } }
        private readonly int port;
        private bool handlingDashboardRequest;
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
        private ToolStripItem updateItem, quitItem, modeStatus, computeItem, localItem, normalItem;
         private LauncherSignals signals;
        private bool switching, checkingUpdate;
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

        public static void Run(string root, string cargo, string model, int port, string startupDirectory, string target, string revision, bool atLogon)
        {
            if (port == OllamaPort || port == 8788) throw new ArgumentException("Dashboard port must differ from Ollama (11434) and retired SSH MCP (8788).");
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
                    using (var session = new Session(root, cargo, model, port, startupDirectory, target, revision, atLogon))
                    {
                        Application.Run(session);
                        if (session.startupError != null) throw new InvalidOperationException(session.startupError.Message, session.startupError);
                    }
                }
                finally { singleInstance.ReleaseMutex(); }
            }
        }

        private Session(string root, string cargo, string model, int port, string startupDirectory, string target, string revision, bool atLogon)
        {
            this.root = root;
            this.port = port;
            this.startupDirectory = startupDirectory;
            this.target = target;
            this.revision = revision;
            requestedModel = model;
            localData = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "LyraAI");
            // Old unauthenticated telemetry preference is deliberately ignored.
            logs = Path.Combine(localData, "logs");
            piDirectory = Path.Combine(localData, "pi-agent");
            Directory.CreateDirectory(logs);
            // The old saved SSH mode must not silently launch an ordinary
            // server on sign-in or an unattended restart.
            if (atLogon) throw new InvalidOperationException("Automatic startup is retired.");
            ReadMode();

            job = new ProcessJob();
            http = new HttpClient(new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false }) { Timeout = TimeSpan.FromSeconds(1) };
            timer = new System.Windows.Forms.Timer { Interval = 350 };
            timer.Tick += OnTick;

            try
            {
                Console.WriteLine("Building Lyra in release mode...");
                build = job.Start(cargo, "build --release --locked -p " + AgentBinary + " --bin " + AgentBinary +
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
            localItem = menu.Items.Add("Switch to Lyra Local", null, async delegate { await ChangeModeAsync(false); });
            computeItem = menu.Items.Add("Switch to Lyra Compute...", null, async delegate { await ChangeModeAsync(true); });
            normalItem = menu.Items.Add("Restart current mode", null, async delegate { await RestartDashboardAsync(); });
            menu.Items.Add("Open logs folder", null, delegate {
                using (Process.Start(new ProcessStartInfo(logs) { UseShellExecute = true })) { }
            });
            menu.Items.Add(new ToolStripSeparator());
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

        private void ReadMode()
        {
            using (var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(LauncherKey))
            {
                object mode = key == null ? null : key.GetValue("RunMode", null, Microsoft.Win32.RegistryValueOptions.DoNotExpandEnvironmentNames);
                if (mode == null)
                {
                    object legacy = key == null ? null : key.GetValue("Mode", null, Microsoft.Win32.RegistryValueOptions.DoNotExpandEnvironmentNames);
                    if (legacy != null && !"dashboard".Equals(legacy))
                        throw new InvalidOperationException("Retired SSH startup mode. Clear the old Launcher Mode registry value explicitly before starting Lyra.");
                }
                else if ("paired".Equals(mode)) compute = true;
                else if (!"local".Equals(mode)) throw new InvalidOperationException("Invalid saved Lyra run mode; no server started.");
                computeAddress = key == null ? "" : key.GetValue("PairedAddress", "") as string;
                startStrata = key != null && object.Equals(key.GetValue("PairedStartStrata", 0), 1);
            }
        }

        private void SaveMode(bool nextCompute, string address, bool strata)
        {
            using (var key = Microsoft.Win32.Registry.CurrentUser.CreateSubKey(LauncherKey))
            {
                if (nextCompute)
                {
                    key.SetValue("PairedAddress", address, Microsoft.Win32.RegistryValueKind.String);
                    key.SetValue("PairedStartStrata", strata ? 1 : 0, Microsoft.Win32.RegistryValueKind.DWord);
                }
                key.SetValue("RunMode", nextCompute ? "paired" : "local", Microsoft.Win32.RegistryValueKind.String);
            }
        }

        private static string[] ComputeAddresses()
        {
            return new[] { "127.0.0.1" }.Concat(NetworkInterface.GetAllNetworkInterfaces()
                .Where(n => n.OperationalStatus == OperationalStatus.Up)
                .SelectMany(n => n.GetIPProperties().UnicastAddresses)
                .Select(a => a.Address.ToString()).Where(IsPrivateIPv4))
                .Distinct().ToArray();
        }

        private bool ChooseCompute(out string address, out bool strata)
        {
            address = null;
            strata = false;
            using (var form = new Form { Text = "Lyra Compute", Width = 430, Height = 245,
                FormBorderStyle = FormBorderStyle.FixedDialog, StartPosition = FormStartPosition.CenterScreen,
                MaximizeBox = false, MinimizeBox = false, ShowInTaskbar = true })
            using (var label = new Label { Left = 15, Top = 15, Width = 380, Height = 55,
                Text = "Select the private IPv4 address reachable from your laptop. Loopback is for local testing only. RPC: 8789, owner UI: 8790." })
            using (var choices = new ComboBox { Left = 15, Top = 75, Width = 380, DropDownStyle = ComboBoxStyle.DropDownList })
            using (var engine = new CheckBox { Left = 15, Top = 112, Width = 380, Text = "Start configured RustingStrata", Checked = startStrata })
            using (var ok = new Button { Left = 225, Top = 152, Width = 80, Text = "OK", DialogResult = DialogResult.OK, Enabled = false })
            using (var cancel = new Button { Left = 315, Top = 152, Width = 80, Text = "Cancel", DialogResult = DialogResult.Cancel })
            {
                choices.Items.AddRange(ComputeAddresses());
                choices.SelectedIndexChanged += delegate { ok.Enabled = choices.SelectedIndex >= 0; };
                if (computeAddress != null && choices.Items.Contains(computeAddress)) choices.SelectedItem = computeAddress;
                form.Controls.AddRange(new Control[] { label, choices, engine, ok, cancel });
                form.AcceptButton = ok;
                form.CancelButton = cancel;
                if (form.ShowDialog() != DialogResult.OK || choices.SelectedIndex < 0) return false;
                address = (string)choices.SelectedItem;
                strata = engine.Checked;
                return true;
            }
        }

        private async Task ChangeModeAsync(bool nextCompute, LauncherSignals.CommandMarker command = null)
        {
            if (!CanRestart()) return;
            string address = computeAddress;
            bool strata = startStrata;
            bool install = false;
            // Disable reentrant tray operations while modal dialogs are open.
            switching = true;
            RefreshTray();
            try
            {
                if (nextCompute)
                {
                    if (command == null)
                    {
                        if (!ChooseCompute(out address, out strata)) return;
                    }
                    else
                    {
                        address = command.address;
                        strata = command.start_strata;
                        if (address == null || !ComputeAddresses().Contains(address))
                            throw new InvalidOperationException("Selected Compute address is unavailable.");
                    }
                    if (!File.Exists(Path.Combine(localData, "managed-compute-runtime.json")))
                    {
                        if (MessageBox.Show("Prepare the shared Pi runtime now? Local and Compute use the same official Pi installation; Compute remains protected.",
                            "Lyra Compute", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
                        install = true;
                    }
                }
                if (MessageBox.Show("Switch Lyra mode? Active tasks will be interrupted and the current server will stop. " +
                    (nextCompute ? "The protected paired listener will start on " + address + ":8789." : "The ordinary local dashboard will start."),
                    "Lyra AI", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
                await ReplaceChildAsync(nextCompute, address, strata, install, true);
            }
            catch (Exception error) { MessageBox.Show(error.Message, "Lyra AI", MessageBoxButtons.OK, MessageBoxIcon.Error); }
            finally
            {
                switching = false;
                RefreshTray();
            }
        }

        private void EnsureTray()
        {
            if (icon != null) return;
            ShowTray();
            dashboardActivation = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\LyraAI.Activate");
        }

        private void MarkLauncherReady()
        {
            // Outer launcher may return once the tray can be used, including
            // an explicitly stopped protected startup after an error.
            string marker = Path.Combine(startupDirectory, "ready");
            if (!File.Exists(marker)) File.WriteAllText(marker, "");
        }

        private static bool IsPrivateIPv4(string value)
        {
            System.Net.IPAddress address;
            if (!System.Net.IPAddress.TryParse(value, out address) ||
                address.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork) return false;
            var b = address.GetAddressBytes();
            return b[0] == 10 || (b[0] == 172 && b[1] >= 16 && b[1] <= 31) || (b[0] == 192 && b[1] == 168);
        }

        private async Task UpdateAndRestartAsync()
        {
            if (stopped || quitting || switching || checkingUpdate || stage != Stage.Ready) return;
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
                    // Keep the tray available even if a saved mode fails to start.
                    EnsureTray();
                    BeginProbe(Stage.WaitingForPort);
                }

                if (stage == Stage.WaitingForPort)
                {
                    string blocked = PortConflict();
                    if (blocked != null)
                    {
                        if (Stopwatch.GetTimestamp() >= deadline) throw new InvalidOperationException(blocked);
                        if (waitingFor != blocked) Console.WriteLine(blocked);
                        waitingFor = blocked;
                        timer.Interval = 1000;
                        return;
                    }
                    waitingFor = null;
                    StartChild();
                }

                CheckAlive(lyra, "Lyra", Log("lyra"));
                if (stage == Stage.StartingLyra)
                {
                    if (!ChildReady()) return;
                    if (ReadWhenReady(dashboard) == null) return;
                    PrintLogs(drain: true);
                    StopFollowingLogs();
                    stage = Stage.Ready;
                    timer.Interval = 2000;
                    bool firstStart = !hasReachedReady;
                    hasReachedReady = true;
                    EnsureTray();
                    MarkLauncherReady();
                    Console.WriteLine("Ready: " + dashboard);
                    RefreshTray();
                    OpenDashboard(installedOnly: firstStart && !compute);
                }
                if (!openingDashboard && dashboardActivation != null && dashboardActivation.WaitOne(0)) OpenDashboard();
                if (stage == Stage.Ready && CanRestart() && !handlingDashboardRequest)
                    ProcessDashboardRequest();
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
                    // Keep the local tray available for explicit restart after failure.
                    StopFollowingLogs();
                    job.Dispose();
                    // Retain the old child handle until the next stop/retry
                    // has verified that it actually exited.
                    stage = Stage.Offline;
                    Console.WriteLine("Lyra stopped: " + error.Message);
                    MarkLauncherReady();
                    RefreshTray();
                    icon.ShowBalloonTip(7000, "Lyra AI: stopped", error.Message, ToolTipIcon.Error);
                }
            }
        }

        private bool ConfirmDashboardAction(string message)
        {
            // Modal dialogs run a nested UI message loop. Disable competing
            // tray operations until the owner has made the decision.
            switching = true;
            RefreshTray();
            try
            {
                return MessageBox.Show(message, "Lyra AI", MessageBoxButtons.OKCancel,
                    MessageBoxIcon.Warning) == DialogResult.OK;
            }
            finally
            {
                switching = false;
                RefreshTray();
            }
        }

        private async void ProcessDashboardRequest()
        {
            var current = signals;
            if (current == null || handlingDashboardRequest) return;
            LauncherSignals.RequestMarker request = null;
            try
            {
                request = current.ReadRequest();
                if (request == null) return;
                handlingDashboardRequest = true;
                var command = request.command;
                switch (command.action)
                {
                    case "configure":
                        await ChangeModeAsync(command.compute, command);
                        break;
                    case "restart":
                        await RestartDashboardAsync();
                        break;
                    case "update":
                        if (ConfirmDashboardAction("Check for updates and restart if available? Active work may be interrupted.")
                            && signals == current && CanRestart())
                            await UpdateAndRestartAsync();
                        break;
                    case "logs":
                        if (ConfirmDashboardAction("Open the Lyra logs folder?") && signals == current && CanRestart())
                            using (Process.Start(new ProcessStartInfo(logs) { UseShellExecute = true })) { }
                        break;
                    case "quit":
                        if (ConfirmDashboardAction("Quit Lyra? Active work may be interrupted.")
                            && signals == current && CanRestart())
                            await QuitAsync();
                        break;
                    default: throw new InvalidDataException("Unknown dashboard launcher action.");
                }
            }
            catch (Exception error)
            {
                Console.WriteLine("Local dashboard request failed: " + error.GetType().Name);
            }
            finally
            {
                if (request != null)
                {
                    try { current.FinishRequest(request.id, "handled"); }
                    catch (Exception error) { Console.WriteLine("Could not complete local launcher request: " + error.GetType().Name); }
                }
                handlingDashboardRequest = false;
            }
        }

        private void RefreshTray()
        {
            if (icon == null) return;
            bool available = !stopped && !quitting && !switching && !checkingUpdate;
            string mode = compute ? "Lyra Compute" : "Lyra Local";
            string label = switching ? "Switching mode..." :
                stage == Stage.Offline ? mode + " stopped" :
                stage != Stage.Ready ? "Starting " + mode + "..." : mode;
            modeStatus.Text = label;
            icon.Text = label;
            localItem.Enabled = CanRestart() && compute;
            computeItem.Text = compute ? "Configure Lyra Compute..." : "Switch to Lyra Compute...";
            computeItem.Enabled = CanRestart();
            normalItem.Enabled = CanRestart();
            updateItem.Enabled = available && stage == Stage.Ready;
            quitItem.Enabled = available;
        }

        private string PortConflict()
        {
            var busy = IPGlobalProperties.GetIPGlobalProperties().GetActiveTcpListeners();
            int[] ports = compute ? new[] { ComputePort, ComputeUiPort } : new[] { port };
            foreach (int candidate in ports)
                if (busy.Any(endpoint => endpoint.Port == candidate))
                    return "Lyra port " + candidate + " is in use. Stop the other server.";
            return null;
        }

        private string Executable { get { return Path.Combine(target, "release", AgentBinary + ".exe"); } }

        private void StartChild()
        {
            if (lyra != null) throw new InvalidOperationException("Previous Lyra process has not been released.");
            signals = new LauncherSignals(startupDirectory);
            signals.PublishSettings(compute, computeAddress ?? "", startStrata, ComputeAddresses());
            readyMarker = null;
            ownerUrl = null;
            string arguments;
            // First launch of either mode may provision the same managed runtime.
            // Keep the timer and tray actions from reentering during confirmation.
            if (!installRuntime && !File.Exists(Path.Combine(localData, "managed-compute-runtime.json")))
            {
                bool wasSwitching = switching;
                switching = true;
                RefreshTray();
                try
                {
                    installRuntime = MessageBox.Show("Install the shared Pi runtime? This downloads official Pi and prepares it for Local and protected Compute. " +
                        (compute ? "Compute requires it." : "You can also install it later in System settings."),
                        "Lyra AI", MessageBoxButtons.YesNo, MessageBoxIcon.Question) == DialogResult.Yes;
                }
                finally
                {
                    switching = wasSwitching;
                    RefreshTray();
                }
                if (compute && !installRuntime)
                    throw new InvalidOperationException("Compute requires an installed Pi runtime.");
            }
            bool provisioning = installRuntime;
            if (compute)
            {
                if (computeAddress == null || !ComputeAddresses().Contains(computeAddress))
                    throw new InvalidOperationException("Saved Compute address is unavailable. Configure Lyra Compute from the tray.");
                arguments = "--paired-listen " + computeAddress + ":" + ComputePort + " --paired-ui-port " + ComputeUiPort;
                if (startStrata) arguments += " --paired-start-rustingstrata";
                arguments += " --pi-agent-dir \"" + piDirectory + "\"" +
                    " --startup-log \"" + Path.Combine(startupDirectory, "startup.log") + "\"";
            }
            else
            {
                string model = PreferredModel();
                string modelArgument = string.IsNullOrEmpty(model) ? "" : " --model \"" + model + "\"";
                arguments = "--port " + port;
                arguments += modelArgument + " --pi-agent-dir \"" + piDirectory + "\"" +
                    " --startup-log \"" + Path.Combine(startupDirectory, "startup.log") + "\"";
            }
            if (provisioning) arguments += " --install-pi-runtime";
            installRuntime = false; // one explicit authorization only
            arguments += " --internal-supervisor-dir \"" + signals.DirectoryPath + "\"";
            Console.WriteLine(compute ? "Starting Lyra Compute..." : "Starting Lyra Local...");
            lyra = job.Start(Executable, arguments, root, Log("lyra"));
            FollowLog("lyra");
            dashboardOpened = false;
            lastDashboardLaunch = 0;
            BeginProbe(Stage.StartingLyra);
            if (provisioning) deadline = Stopwatch.GetTimestamp() + 1200 * Stopwatch.Frequency;
            RefreshTray();
        }

        private bool ChildReady()
        {
            if (Stopwatch.GetTimestamp() >= deadline)
                throw new TimeoutException("Lyra startup timed out. Logs: " + logs);
            if (readyMarker == null)
            {
                readyMarker = signals.ReadReady(lyra.Id, DashboardPort, compute ? "compute" : "dashboard");
                if (readyMarker == null) return false;
                ownerUrl = readyMarker.owner_url;
            }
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
                try { signals.RequestStop(); }
                catch (Exception error) { Console.WriteLine("Could not request graceful stop: " + error.Message); }
                await WaitForExitAsync(child, 8);
            }
            // Close the entire old job before creating another server. This
            // also terminates remaining engine/worker descendants.
            job.Dispose();
            if (child != null)
            {
                if (!await WaitForExitAsync(child, 5))
                    throw new InvalidOperationException("Previous Lyra process did not exit; refusing to start another mode.");
                child.Dispose();
                lyra = null;
            }
            signals = null;
            readyMarker = null;
            ownerUrl = null;
        }

        private bool CanRestart()
        {
            return !stopped && !quitting && !switching && !checkingUpdate && !openingDashboard
                && (stage == Stage.Offline || stage == Stage.Ready);
        }

        private async Task RestartDashboardAsync()
        {
            if (!CanRestart()) return;
            switching = true;
            RefreshTray();
            try
            {
                if (MessageBox.Show("Restart Lyra? Active work may be interrupted.",
                    "Lyra AI", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
                await ReplaceChildAsync(compute, computeAddress, startStrata, false, false);
            }
            catch (Exception error) { MessageBox.Show(error.Message, "Lyra AI", MessageBoxButtons.OK, MessageBoxIcon.Error); }
            finally
            {
                switching = false;
                RefreshTray();
            }
        }

        private async Task ReplaceChildAsync(bool nextCompute, string address, bool strata, bool install, bool save)
        {
            try
            {
                await StopChildAsync();
                stage = Stage.Offline;
                if (save) SaveMode(nextCompute, address, strata);
                compute = nextCompute;
                computeAddress = address;
                startStrata = strata;
                installRuntime = install;
                string blocked = PortConflict();
                if (blocked != null) throw new InvalidOperationException(blocked);
                job = new ProcessJob();
                StartChild();
            }
            catch
            {
                job.Dispose();
                stage = Stage.Offline;
                installRuntime = false;
                throw;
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
            if (stage != Stage.Ready) {
                if (icon != null) icon.ShowBalloonTip(4000, "Lyra AI", "No Lyra dashboard is running. Use the tray menu.", ToolTipIcon.Info);
                return;
            }
            if (lastDashboardLaunch != 0 && Stopwatch.GetTimestamp() - lastDashboardLaunch < 2 * Stopwatch.Frequency) return;
            openingDashboard = true;
            RefreshTray();
            try
            {
                if (compute)
                {
                    if (string.IsNullOrEmpty(ownerUrl)) throw new InvalidOperationException("Compute owner URL unavailable.");
                    using (Process.Start(new ProcessStartInfo(ownerUrl) { UseShellExecute = true })) { }
                    dashboardOpened = true;
                    lastDashboardLaunch = Stopwatch.GetTimestamp();
                    return;
                }
                string appName = InstalledDashboard.AppName(dashboard);
                IntPtr window = await Task.Run(() => InstalledDashboard.FindWindow(appName));
                if (stopped || quitting || switching || stage != Stage.Ready) return;
                bool installedDashboard = window != IntPtr.Zero;
                if (installedOnly && installedDashboard) return;
                if (!installedDashboard)
                {
                    bool launched = await Task.Run(() => InstalledDashboard.TryLaunch(appName));
                    if (stopped || quitting || switching || stage != Stage.Ready) return;
                    if (launched)
                    {
                        dashboardOpened = true;
                        lastDashboardLaunch = Stopwatch.GetTimestamp();
                        return;
                    }
                    if (installedOnly) return;
                    window = await Task.Run(() => BrowserTab.SelectExisting());
                }
                if (stopped || quitting || switching || stage != Stage.Ready) return;
                if (window != IntPtr.Zero)
                {
                    BrowserTab.Activate(window);
                    if (!dashboardOpened)
                    {
                        await Task.Delay(120);
                        if (!stopped && !quitting && !switching && stage == Stage.Ready) dashboardOpened = BrowserTab.RefreshOnFirstOpen(window, installedDashboard);
                    }
                    return;
                }
                using (Process.Start(new ProcessStartInfo(dashboard) { UseShellExecute = true })) { }
                dashboardOpened = true;
                lastDashboardLaunch = Stopwatch.GetTimestamp();
            }
            catch (Exception error)
            {
                if (!stopped) icon.ShowBalloonTip(5000, "Lyra AI", compute ? "Could not open Compute owner UI." : error.Message, ToolTipIcon.Error);
            }
            finally
            {
                openingDashboard = false;
                if (!stopped) RefreshTray();
            }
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

        public sealed class PiSettings { public string defaultModel { get; set; } }
    }
}
