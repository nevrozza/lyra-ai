using System.Diagnostics;
using System.Text;
using System.Text.RegularExpressions;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

internal static class Program
{
    [STAThread]
    static void Main()
    {
        ApplicationConfiguration.Initialize();
        using var form = new ClientWindow();
        Application.Run(form);
    }
}

internal sealed class ClientWindow : Form
{
    private readonly Label status = new() { Dock = DockStyle.Fill, TextAlign = ContentAlignment.MiddleCenter, Text = "Starting Lyra Client…" };
    private readonly NotifyIcon tray = new() { Text = "Lyra Client", Icon = SystemIcons.Application, Visible = true };
    private readonly string profile = Path.Combine(Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..")), "cache", "webview-" + Guid.NewGuid().ToString("N"));
    private Process? child;
    private WebView2? browser;
    private bool quitting;
    private bool failed;
    private const string Prefix = "LYRA_DESKTOP_READY ";

    internal ClientWindow()
    {
        Text = "Lyra Client";
        Width = 1280; Height = 840; MinimumSize = new Size(640, 480);
        StartPosition = FormStartPosition.CenterScreen;
        Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath) ?? SystemIcons.Application;
        tray.Icon = Icon;
        Controls.Add(status);
        var menu = new ContextMenuStrip();
        menu.Items.Add("Open Lyra Client", null, (_, _) => OpenWindow());
        menu.Items.Add("Quit", null, async (_, _) => await Quit());
        tray.ContextMenuStrip = menu;
        tray.DoubleClick += (_, _) => OpenWindow();
        FormClosing += (_, e) => {
            if (quitting) return;
            if (e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; Hide(); }
            else { try { child?.StandardInput.Close(); } catch { } }
        };
        Shown += async (_, _) => await StartClient();
    }

    private void OpenWindow()
    {
        Show();
        if (WindowState == FormWindowState.Minimized) WindowState = FormWindowState.Normal;
        Activate();
    }

    private static bool IsLocal(string? value)
    {
        return Uri.TryCreate(value, UriKind.Absolute, out var u) &&
            u.Scheme == "http" && u.Host == "127.0.0.1" && u.Port == 8787 &&
            u.UserInfo.Length == 0;
    }

    private static bool IsPage(string? value)
    {
        return IsLocal(value) && Uri.TryCreate(value, UriKind.Absolute, out var u) &&
            (u.AbsolutePath == "/" || u.AbsolutePath == "/viewer") && u.Query.Length == 0;
    }

    private async Task<string> ReadReady(StreamReader reader, CancellationToken token)
    {
        var line = new StringBuilder();
        var buffer = new char[1];
        while (line.Length < 1024)
        {
            if (await reader.ReadAsync(buffer.AsMemory(), token) == 0) break;
            if (buffer[0] == '\n') return line.ToString().TrimEnd('\r');
            line.Append(buffer[0]);
        }
        throw new IOException("Invalid startup frame");
    }

    private async Task StartClient()
    {
        try
        {
            var executable = Path.Combine(AppContext.BaseDirectory, "lyra-client.exe");
            var start = new ProcessStartInfo(executable, "serve --desktop")
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
                WorkingDirectory = AppContext.BaseDirectory
            };
            child = new Process { StartInfo = start, EnableRaisingEvents = true };
            child.Exited += (_, _) => {
                if (!IsDisposed && IsHandleCreated)
                    try { BeginInvoke(new Action(() => { if (!quitting) Fail("Client process stopped. Restart Lyra Client."); })); }
                    catch (InvalidOperationException) { }
            };
            if (!child.Start()) throw new IOException("Client start failed");
            child.ErrorDataReceived += (_, _) => { }; // Drain without logging secrets.
            child.BeginErrorReadLine();
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(30));
            var line = await ReadReady(child.StandardOutput, timeout.Token);
            if (!line.StartsWith(Prefix, StringComparison.Ordinal)) throw new IOException("Invalid readiness");
            var url = line[Prefix.Length..];
            if (!Regex.IsMatch(url, @"\Ahttp://127\.0\.0\.1:8787/#[A-Za-z0-9_-]{43}\z"))
                throw new IOException("Invalid owner URL");
            if (quitting || failed) return;
            // Do not store the private owner URL in command arguments, disk or logs.
            browser = new WebView2 { Dock = DockStyle.Fill };
            var env = await CoreWebView2Environment.CreateAsync(userDataFolder: profile);
            if (quitting || failed) return;
            await browser.EnsureCoreWebView2Async(env);
            if (quitting || failed) return;
            var core = browser.CoreWebView2;
            core.Settings.AreHostObjectsAllowed = false;
            core.Settings.IsWebMessageEnabled = false;
            core.Settings.AreDevToolsEnabled = false;
            core.Settings.AreDefaultContextMenusEnabled = false;
            core.Settings.IsStatusBarEnabled = false;
            core.Settings.IsPasswordAutosaveEnabled = false;
            core.Settings.IsGeneralAutofillEnabled = false;
            core.NavigationStarting += (_, e) => e.Cancel = !IsPage(e.Uri);
            core.FrameNavigationStarting += (_, e) => e.Cancel = true;
            core.NewWindowRequested += (_, e) => e.Handled = true;
            core.DownloadStarting += (_, e) => e.Cancel = true;
            core.PermissionRequested += (_, e) => e.State = CoreWebView2PermissionState.Deny;
            core.ProcessFailed += (_, _) => Fail("WebView stopped. Restart Lyra Client.");
            core.AddWebResourceRequestedFilter("*", CoreWebView2WebResourceContext.All);
            core.WebResourceRequested += (_, e) => {
                if (!IsLocal(e.Request.Uri))
                    e.Response = env.CreateWebResourceResponse(null, 403, "Forbidden", "");
            };
            Controls.Add(browser);
            browser.BringToFront();
            core.Navigate(url);
        }
        catch (Exception)
        {
            if (!quitting) Fail("Could not start Client. Check WebView2 Runtime, port 8787 and other Client instances.");
        }
    }

    private void Fail(string message)
    {
        if (quitting) return;
        failed = true;
        browser?.Dispose();
        browser = null;
        status.Text = message;
        status.BringToFront();
        try { child?.StandardInput.Close(); } catch { }
    }

    private async Task Quit()
    {
        if (quitting) return;
        quitting = true;
        tray.Visible = false;
        browser?.Dispose();
        try
        {
            if (child is { HasExited: false })
            {
                child.StandardInput.Close();
                using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(15));
                try { await child.WaitForExitAsync(timeout.Token); }
                catch (OperationCanceledException) { child.Kill(entireProcessTree: true); await child.WaitForExitAsync(); }
            }
        }
        catch (Exception) { }
        finally { Close(); }
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            tray.Dispose();
            browser?.Dispose();
            try { child?.StandardInput.Close(); } catch { }
            child?.Dispose();
            try { Directory.Delete(profile, true); } catch { }
        }
        base.Dispose(disposing);
    }
}
