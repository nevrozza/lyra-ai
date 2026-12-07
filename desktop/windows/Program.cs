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
    private readonly ToolStripMenuItem status, open, copyCode, resetCode, update;
    private readonly System.Windows.Forms.Timer timer;
    private readonly EventWaitHandle activate;
    private Process child;
    private bool ready, opening, requestingCode, quitting, started, checkingUpdate, pollingLauncher, handlingLauncher, restartingClient;

    internal ClientTray(EventWaitHandle activate)
    {
        this.activate = activate;
        image = Icon.ExtractAssociatedIcon(Application.ExecutablePath) ?? (Icon)SystemIcons.Application.Clone();
        menu = new ContextMenuStrip();
        status = (ToolStripMenuItem)menu.Items.Add("Starting local client...");
        status.Enabled = false;
        open = (ToolStripMenuItem)menu.Items.Add("Open Lyra Client", null, async (s,e) => await OpenBrowser());
        copyCode = (ToolStripMenuItem)menu.Items.Add("Copy browser access code", null, async (s,e) => await CopyCode());
        resetCode = (ToolStripMenuItem)menu.Items.Add("Reset browser access", null, async (s,e) => await ResetBrowserAccess());
        menu.Items.Add(new ToolStripSeparator());
        update = (ToolStripMenuItem)menu.Items.Add("Check for Updates...", null, async (s,e) => await CheckUpdates());
        menu.Items.Add("Quit", null, async (s,e) => await Quit());
        tray = new NotifyIcon { Text = "Lyra Client", Icon = image, ContextMenuStrip = menu, Visible = true };
        tray.MouseClick += (s,e) => { if(e.Button==MouseButtons.Left) menu.Show(Cursor.Position); };
        timer = new System.Windows.Forms.Timer { Interval=350 };
        timer.Tick += async (s,e) => {
            if(!started){started=true;await StartClient();return;}
            if(child!=null && child.HasExited && !quitting && ready) Fail("Local Client stopped.");
            if(ready && activate.WaitOne(0)) await OpenBrowser();
            await PollLauncher();
        };
        Refresh();
        timer.Start();
    }

    private void Refresh()
    {
        open.Enabled=ready&&!quitting&&!opening;
        copyCode.Enabled=ready&&!quitting&&!requestingCode&&!checkingUpdate&&!pollingLauncher&&!handlingLauncher;
        resetCode.Enabled=ready&&!quitting&&!requestingCode&&!checkingUpdate&&!pollingLauncher&&!handlingLauncher;
        update.Enabled=ready&&!quitting&&!checkingUpdate&&!requestingCode&&!pollingLauncher&&!handlingLauncher;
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
        if(!ready||quitting||requestingCode||pollingLauncher||handlingLauncher||checkingUpdate)return;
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

    private async Task ResetBrowserAccess()
    {
        if(!ready||quitting||requestingCode||pollingLauncher||handlingLauncher||checkingUpdate)return;
        requestingCode=true;Refresh();
        if(MessageBox.Show("Sign out every remembered browser? Running model tasks will not be stopped.",
            "Lyra Client",MessageBoxButtons.YesNo,MessageBoxIcon.Question)!=DialogResult.Yes){requestingCode=false;Refresh();return;}
        try
        {
            var command=Encoding.ASCII.GetBytes("DROP\n");
            await child.StandardInput.BaseStream.WriteAsync(command,0,command.Length);
            await child.StandardInput.BaseStream.FlushAsync();
            if(await ReadFrame()!="LYRA_BROWSER_RESET")throw new IOException("Browser access reset failed.");
            tray.ShowBalloonTip(4000,"Lyra Client","Browser access reset. Copy a new access code to sign in.",ToolTipIcon.Info);
        }
        catch(Exception){Fail("Could not reset browser access. Restart Client.");}
        finally{requestingCode=false;Refresh();}
    }

    private async Task PollLauncher()
    {
        if(!ready||quitting||requestingCode||checkingUpdate||pollingLauncher||handlingLauncher||restartingClient)return;
        pollingLauncher=true;Refresh();
        string frame;
        try
        {
            var command=Encoding.ASCII.GetBytes("MENU\n");
            await child.StandardInput.BaseStream.WriteAsync(command,0,command.Length);
            await child.StandardInput.BaseStream.FlushAsync();
            frame=await ReadFrame();
        }
        catch(Exception){if(!quitting)Fail("Could not contact local Client.");return;}
        finally{pollingLauncher=false;Refresh();}
        if(frame=="LYRA_MENU_NONE"||quitting||!ready)return;
        if(frame=="LYRA_MENU_PICK_FILES")
        {
            handlingLauncher=true;Refresh();
            try
            {
                string[] paths=new string[0];
                using(var dialog=new OpenFileDialog())
                {
                    dialog.Title="Choose reference files";
                    dialog.Multiselect=true;
                    dialog.CheckFileExists=true;
                    if(dialog.ShowDialog()==DialogResult.OK)paths=dialog.FileNames;
                }
                if(quitting||!ready)return;
                var hex=BitConverter.ToString(Encoding.UTF8.GetBytes(string.Join("\0",paths))).Replace("-","");
                var result=Encoding.ASCII.GetBytes("PICK_FILES\n"+hex+"\n");
                await child.StandardInput.BaseStream.WriteAsync(result,0,result.Length);
                await child.StandardInput.BaseStream.FlushAsync();
            }
            catch(Exception){if(!quitting)Fail("Could not return selected files.");}
            finally{handlingLauncher=false;Refresh();}
            return;
        }
        if(frame=="LYRA_MENU_PICK_FOLDER")
        {
            handlingLauncher=true;Refresh();
            try
            {
                string path="";
                using(var dialog=new FolderBrowserDialog())
                {
                    dialog.Description="Choose project folder on this device";
                    dialog.ShowNewFolderButton=true;
                    if(dialog.ShowDialog()==DialogResult.OK)path=dialog.SelectedPath;
                }
                if(quitting||!ready)return;
                var hex=BitConverter.ToString(Encoding.UTF8.GetBytes(path)).Replace("-","");
                var result=Encoding.ASCII.GetBytes("PICK\n"+hex+"\n");
                await child.StandardInput.BaseStream.WriteAsync(result,0,result.Length);
                await child.StandardInput.BaseStream.FlushAsync();
            }
            catch(Exception){if(!quitting)Fail("Could not return selected folder.");}
            finally{handlingLauncher=false;Refresh();}
            return;
        }
        string title;
        switch(frame)
        {
            case "LYRA_MENU_UPDATE":title="Check for updates?";break;
            case "LYRA_MENU_RESTART":title="Restart local Client?";break;
            case "LYRA_MENU_LOGS":title="Open Client data and logs?";break;
            case "LYRA_MENU_QUIT":title="Quit Lyra Client?";break;
            default:Fail("Invalid launcher response.");return;
        }
        handlingLauncher=true;Refresh();
        try
        {
            if(MessageBox.Show(title+"\nRequested from the local dashboard. Restarting or quitting may interrupt active work.",
                "Lyra Client",MessageBoxButtons.YesNo,MessageBoxIcon.Question)!=DialogResult.Yes||quitting||!ready)return;
            switch(frame)
            {
                case "LYRA_MENU_UPDATE":await CheckUpdates();break;
                case "LYRA_MENU_RESTART":await RestartClient();break;
                case "LYRA_MENU_LOGS":
                    using(Process.Start(new ProcessStartInfo(Path.GetFullPath(Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"..","data","logs"))){UseShellExecute=true})){}
                    break;
                case "LYRA_MENU_QUIT":await Quit();break;
            }
        }
        catch(Exception e){MessageBox.Show(e.Message,"Lyra Client",MessageBoxButtons.OK,MessageBoxIcon.Error);}
        finally{handlingLauncher=false;if(!quitting)Refresh();}
    }

    private async Task RestartClient()
    {
        if(!ready||quitting||checkingUpdate||requestingCode||pollingLauncher)return;
        restartingClient=true;ready=false;Refresh();status.Text="Restarting local Client...";
        try
        {
            await StopChild();
            if(child==null||child.ExitCode!=0)throw new IOException("Client did not shut down cleanly. Restart cancelled.");
            child.Dispose();child=null;
            await StartClient();
        }
        catch(Exception e){Fail(e.Message);}
        finally{restartingClient=false;Refresh();}
    }

    private string UpdateScript()
    {
        var bin=new DirectoryInfo(AppDomain.CurrentDomain.BaseDirectory);
        var portable=bin.Parent;
        var target=portable==null?null:portable.Parent;
        var root=target==null?null:target.Parent;
        if(portable==null||target==null||root==null||
            !String.Equals(bin.Name,"bin",StringComparison.OrdinalIgnoreCase)||
            !String.Equals(portable.Name,"windows-client",StringComparison.OrdinalIgnoreCase)||
            !String.Equals(target.Name,"target",StringComparison.OrdinalIgnoreCase)||
            !(Directory.Exists(Path.Combine(root.FullName,".git"))||File.Exists(Path.Combine(root.FullName,".git"))))
            throw new IOException("The original Git checkout is required for updates.");
        var script=Path.Combine(root.FullName,"desktop","windows","Update-Client.ps1");
        if(!File.Exists(script))throw new IOException("Update script not found. Rebuild Client from the original checkout.");
        return script;
    }

    private ProcessStartInfo UpdateCommand(string script,string args)
    {
        var powershell=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"WindowsPowerShell","v1.0","powershell.exe");
        return new ProcessStartInfo(powershell,"-NoProfile -ExecutionPolicy Bypass -File \""+script+"\" "+args);
    }

    private async Task CheckUpdates()
    {
        if(!ready||quitting||checkingUpdate||requestingCode||pollingLauncher||restartingClient)return;
        checkingUpdate=true;update.Text="Checking for updates...";Refresh();
        try
        {
            var script=UpdateScript();
            var info=UpdateCommand(script,"-Check");
            info.UseShellExecute=false;info.CreateNoWindow=true;
            info.RedirectStandardOutput=true;info.RedirectStandardError=true;
            string latest;
            using(var check=Process.Start(info))
            {
                if(check==null)throw new IOException("Could not start update check.");
                var output=check.StandardOutput.ReadToEndAsync();
                var error=check.StandardError.ReadToEndAsync();
                var exited=Task.Run(()=>check.WaitForExit());
                if(await Task.WhenAny(exited,Task.Delay(45000))!=exited)
                {
                    try{check.Kill();}catch{}
                    throw new IOException("GitHub update check timed out.");
                }
                latest=(await output).Trim();
                var diagnostic=await error;
                if(check.ExitCode!=0||!Regex.IsMatch(latest,@"\A[0-9a-f]{40}\z"))
                    throw new IOException("Could not check for updates. Check Git, main branch and local changes.\n"+diagnostic);
            }
            if(quitting)return;
            var revisionFile=Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"source-revision.txt");
            var installed=File.Exists(revisionFile)?File.ReadAllText(revisionFile).Trim():"";
            if(installed==latest)
            {
                MessageBox.Show("Lyra Client is up to date.","Lyra Client",MessageBoxButtons.OK,MessageBoxIcon.Information);
                return;
            }
            if(MessageBox.Show("A new version is available. Finish your current tasks before installing. Client will stop, rebuild and restart.",
                "Lyra Client",MessageBoxButtons.YesNo,MessageBoxIcon.Question)!=DialogResult.Yes)return;
            if(quitting)return;
            quitting=true;ready=false;Refresh();status.Text="Stopping local Client...";
            tray.ShowBalloonTip(5000,"Lyra Client","Waiting for local workspace sessions to stop...",ToolTipIcon.Info);
            try
            {
                if(child!=null)
                {
                    await StopChild();
                    if(child.ExitCode!=0)throw new IOException("Client did not shut down cleanly. Update cancelled.");
                }
                var restart=UpdateCommand(script,"-ExpectedRevision "+latest+" -WaitForProcess "+Process.GetCurrentProcess().Id);
                restart.UseShellExecute=true;
                using(var updater=Process.Start(restart))
                {
                    if(updater==null)throw new IOException("Could not start updater.");
                }
            }
            catch(Exception error){MessageBox.Show(error.Message,"Lyra Client",MessageBoxButtons.OK,MessageBoxIcon.Error);}
            finally{ExitThread();}
        }
        catch(Exception error){if(!quitting)MessageBox.Show(error.Message,"Lyra Client",MessageBoxButtons.OK,MessageBoxIcon.Error);}
        finally{checkingUpdate=false;update.Text="Check for Updates...";if(!quitting)Refresh();}
    }

    private async Task StopChild()
    {
        if(child==null||child.HasExited)return;
        try
        {
            var command=Encoding.ASCII.GetBytes("STOP\n");
            await child.StandardInput.BaseStream.WriteAsync(command,0,command.Length);
            await child.StandardInput.BaseStream.FlushAsync();
        }
        catch{}
        finally{try{child.StandardInput.Close();}catch{}}
        await Task.Run(()=>child.WaitForExit());
    }

    private async Task Quit()
    {
        if(quitting||restartingClient||checkingUpdate)return;
        quitting=true;ready=false;Refresh();status.Text="Stopping local Client...";
        try
        {
            if(child!=null)
            {
                await StopChild();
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
