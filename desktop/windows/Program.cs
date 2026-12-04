using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;
using LyraTray;

// Only a tray lifecycle controller. Windows' built-in .NET Framework
// compiler is sufficient; no modern .NET SDK, embedded browser or NuGet.
internal static class Program
{
    [STAThread]
    static void Main()
    {
        bool first;
        using (var mutex = new Mutex(true, @"Local\LyraClient.Tray", out first))
        using (var activate = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\LyraClient.Open"))
        {
            if (!first) { activate.Set(); return; }
            try
            {
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                SynchronizationContext.SetSynchronizationContext(new WindowsFormsSynchronizationContext());
                using (var tray = new ClientTray(activate)) Application.Run(tray);
            }
            finally { mutex.ReleaseMutex(); }
        }
    }
}

internal sealed class ClientTray : ApplicationContext
{
    private const string Address = "http://127.0.0.1:8787/";
    private readonly NotifyIcon tray;
    private readonly Icon image;
    private readonly ContextMenuStrip menu;
    private readonly ToolStripMenuItem status, open, copyCode;
    private readonly System.Windows.Forms.Timer timer;
    private readonly EventWaitHandle activate;
    private Process child;
    private bool ready, opening, requestingCode, quitting, started;

    internal ClientTray(EventWaitHandle activate)
    {
        this.activate = activate;
        image = Icon.ExtractAssociatedIcon(Application.ExecutablePath) ?? (Icon)SystemIcons.Application.Clone();
        menu = new ContextMenuStrip();
        status = (ToolStripMenuItem)menu.Items.Add("Starting local client...");
        status.Enabled = false;
        open = (ToolStripMenuItem)menu.Items.Add("Open Lyra Client", null, async (s,e) => await OpenBrowser());
        copyCode = (ToolStripMenuItem)menu.Items.Add("Copy browser access code", null, async (s,e) => await CopyCode());
        menu.Items.Add(new ToolStripSeparator());
        menu.Items.Add("Build / update instructions", null, (s,e) => MessageBox.Show(
            "Quit Lyra Client, then run Build-Lyra-Client-Win.cmd. It pulls and rebuilds without starting the app.",
            "Lyra Client", MessageBoxButtons.OK, MessageBoxIcon.Information));
        menu.Items.Add("Quit", null, async (s,e) => await Quit());
        tray = new NotifyIcon { Text = "Lyra Client", Icon = image, ContextMenuStrip = menu, Visible = true };
        tray.MouseClick += async (s,e) => { if(e.Button==MouseButtons.Left) await OpenBrowser(); };
        timer = new System.Windows.Forms.Timer { Interval=350 };
        timer.Tick += async (s,e) => {
            if(!started){started=true;await StartClient();return;}
            if(child!=null && child.HasExited && !quitting && ready) Fail("Local Client stopped.");
            if(ready && activate.WaitOne(0)) await OpenBrowser();
        };
        Refresh();
        timer.Start();
    }

    private void Refresh()
    {
        open.Enabled=ready&&!quitting&&!opening;
        copyCode.Enabled=ready&&!quitting&&!requestingCode;
    }

    private void Fail(string message)
    {
        ready=false;
        status.Text=message;
        Refresh();
        if(!quitting) tray.ShowBalloonTip(5000,"Lyra Client",message,ToolTipIcon.Error);
        try { if(child!=null) child.StandardInput.Close(); } catch {}
    }

    private async Task<string> ReadFrame()
    {
        var read=child.StandardOutput.ReadLineAsync();
        if(await Task.WhenAny(read,Task.Delay(30000))!=read) throw new IOException("Client response timed out.");
        var line=await read;
        if(line==null||line.Length>128)throw new IOException("Invalid Client response.");
        return line;
    }

    private async Task StartClient()
    {
        try
        {
            var start=new ProcessStartInfo(Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"lyra-client.exe"),"serve --desktop");
            start.UseShellExecute=false;
            start.CreateNoWindow=true;
            start.RedirectStandardInput=true;
            start.RedirectStandardOutput=true;
            start.RedirectStandardError=true;
            start.WorkingDirectory=AppDomain.CurrentDomain.BaseDirectory;
            // Keep the command pipe byte-exact (the Rust reader expects LF).
            child=new Process {StartInfo=start};
            if(!child.Start())throw new IOException("Client start failed.");
            child.ErrorDataReceived+=(s,e)=>{};
            child.BeginErrorReadLine();
            if(await ReadFrame()!="LYRA_DESKTOP_READY")throw new IOException("Invalid Client readiness.");
            if(quitting)return;
            ready=true;status.Text="Local MCP running";Refresh();
            await OpenBrowser();
        }
        catch(Exception){if(!quitting)Fail("Could not start Client. Check port 8787 or other Client instances.");}
    }

    private async Task OpenBrowser()
    {
        if(!ready||quitting||opening)return;
        opening=true;Refresh();
        try
        {
            var window=await Task.Run(()=>BrowserTab.SelectExisting("Lyra Client"));
            if(quitting||!ready)return;
            if(window!=IntPtr.Zero)BrowserTab.Activate(window);
            else using(Process.Start(new ProcessStartInfo(Address){UseShellExecute=true})){}
        }
        catch(Exception){tray.ShowBalloonTip(4000,"Lyra Client","Open "+Address+" in your browser.",ToolTipIcon.Info);}
        finally{opening=false;Refresh();}
    }

    private async Task CopyCode()
    {
        if(!ready||quitting||requestingCode)return;
        requestingCode=true;Refresh();
        try
        {
            var command=Encoding.ASCII.GetBytes("CODE\n");
            await child.StandardInput.BaseStream.WriteAsync(command,0,command.Length);
            await child.StandardInput.BaseStream.FlushAsync();
            var line=await ReadFrame();
            if(!Regex.IsMatch(line,@"\ALYRA_BROWSER [A-Za-z0-9_-]{43}\z"))throw new IOException("Invalid browser code.");
            if(quitting)return;
            Clipboard.SetText(line.Substring("LYRA_BROWSER ".Length));
            tray.ShowBalloonTip(4000,"Lyra Client","Paste the one-time access code in your browser within 60 seconds.",ToolTipIcon.Info);
        }
        catch(Exception){Fail("Could not create browser access code. Restart Client.");}
        finally{requestingCode=false;Refresh();}
    }

    private async Task Quit()
    {
        if(quitting)return;
        quitting=true;ready=false;Refresh();status.Text="Stopping local Client...";
        try
        {
            if(child!=null)
            {
                try{child.StandardInput.Close();}catch{}
                // Let Rust drain guarded work before exiting.
                await Task.Run(()=>child.WaitForExit());
            }
        }
        catch(Exception){}
        finally{ExitThread();}
    }
    protected override void Dispose(bool disposing)
    {
        if(disposing)
        {
            timer.Stop();timer.Dispose();tray.Visible=false;tray.Dispose();menu.Dispose();image.Dispose();
            if(child!=null){try{child.StandardInput.Close();}catch{}child.Dispose();}
        }
        base.Dispose(disposing);
    }
}
