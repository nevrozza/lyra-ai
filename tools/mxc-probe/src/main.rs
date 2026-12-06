//! Disposable native MXC feasibility probe. Never accepts a user project or command.
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(78);
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows::run()
}

#[cfg(windows)]
mod windows {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use mxc_sdk::v1::{
        self, ContainerRequest, Containment, FilesystemPolicy, NetworkAction, NetworkEgressPolicy,
        NetworkIngressPolicy, NetworkPolicy, UiPolicy, WaitResult,
        configs::{ProcessContainerConfig, ProcessContainerUi, ProcessContainerUiIsolation},
    };
    use std::{error::Error, fs, net::TcpListener, path::{Path, PathBuf}, process::Command};

    #[link(name = "advapi32")]
    unsafe extern "system" {}

    type Result<T> = std::result::Result<T, Box<dyn Error>>;

    fn path_string(path: &Path) -> Result<String> {
        // MXC accepts native DOS paths. Do not silently convert a UNC/device path.
        let path = path.canonicalize()?;
        let path = path.to_str().ok_or("Non-Unicode path")?;
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        if path.as_bytes().get(1) != Some(&b':') || !Path::new(path).is_absolute() {
            return Err("Probe requires local DOS paths".into());
        }
        Ok(path.to_owned())
    }

    fn ps_quote(path: &Path) -> Result<String> {
        Ok(format!("'{}'", path_string(path)?.replace('\'', "''")))
    }

    fn encoded_powershell(exe: &str, script: &str) -> String {
        let bytes = script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        format!("\"{exe}\" -NoLogo -NoProfile -NonInteractive -EncodedCommand {}", STANDARD.encode(bytes))
    }

    fn acl_snapshot(system: &Path, paths: &[&Path]) -> Result<Vec<Vec<u8>>> {
        paths.iter().map(|path| {
            let output = Command::new(system.join("System32/icacls.exe")).arg(path).output()?;
            if !output.status.success() { return Err("Cannot inspect original fixture ACL".into()); }
            Ok(output.stdout)
        }).collect()
    }

    struct Fixture {
        system: String,
        first: String,
        second: String,
        scratch: String,
    }

    impl Fixture {
        fn request(&self, command: String, writable: bool) -> ContainerRequest {
            let mut config = ProcessContainerConfig::default();
            // Isolated desktop for shell startup, not desktop control or clipboard.
            let mut ui = ProcessContainerUi::default();
            ui.isolation = ProcessContainerUiIsolation::Desktop;
            config.ui = Some(ui);

            let mut read = vec![self.system.clone()];
            let mut write = vec![self.scratch.clone()];
            let roots = [self.first.clone(), self.second.clone()];
            if writable { write.extend(roots); } else { read.extend(roots); }
            ContainerRequest {
                containment: Containment::ProcessContainer(config),
                working_directory: Some(self.first.clone()),
                environment: Some(vec![
                    ("SystemRoot".into(), self.system.clone()),
                    ("WINDIR".into(), self.system.clone()),
                    ("PATH".into(), format!(r"{}\System32;{}\System32\WindowsPowerShell\v1.0", self.system, self.system)),
                    ("TEMP".into(), self.scratch.clone()),
                    ("TMP".into(), self.scratch.clone()),
                    ("USERPROFILE".into(), self.scratch.clone()),
                ]),
                inherit_default_environment: Some(false),
                filesystem: Some(FilesystemPolicy {
                    readonly_paths: read, readwrite_paths: write, clear_policy_on_exit: Some(true),
                    ..Default::default()
                }),
                network: Some(NetworkPolicy {
                    egress: Some(NetworkEgressPolicy { default: Some(NetworkAction::Deny), ..Default::default() }),
                    ingress: Some(NetworkIngressPolicy { default: Some(NetworkAction::Deny), host_loopback: Some(NetworkAction::Deny) }),
                    ..Default::default()
                }),
                ui: Some(UiPolicy { disable: false, ..Default::default() }),
                timeout_ms: Some(20_000),
                ..ContainerRequest::new(command)
            }
        }

        fn execute(&self, command: String, writable: bool, label: &str) -> Result<()> {
            let request = self.request(command, writable);
            let probe = v1::probe(Some(&request))?;
            if !probe.probes.base_container_api_present || probe.error.is_some() {
                return Err(format!("{label}: native PSEC rejected the exact policy: {:?}", probe.error).into());
            }
            let output = v1::run(request, Default::default())?;
            println!("{label}: {:?}; warnings={:?}", output.outcome, output.warnings);
            if output.outcome != WaitResult::Exited(0) || !output.warnings.is_empty() {
                return Err(format!("{label}: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)).into());
            }
            Ok(())
        }
    }

    pub fn run() -> Result<()> {
        let probe = v1::probe(None)?;
        if !probe.probes.base_container_api_present {
            eprintln!("PSEC_UNAVAILABLE: host lacks native BaseContainer API; no command executed");
            std::process::exit(78);
        }
        if probe.error.is_some() { return Err(format!("Native probe rejected: {:?}", probe.error).into()); }
        let system = PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?);
        let temp = tempfile::tempdir()?;
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let scratch = temp.path().join("scratch");
        for p in [&first, &second, &scratch] { fs::create_dir(p)?; }
        let original = first.join("original.txt");
        let outside = temp.path().join("outside.txt");
        fs::write(&original, b"original")?;
        fs::write(&outside, b"outside")?;
        let inspected = [&first as &Path, &second, &original, &outside];
        let before = acl_snapshot(&system, &inspected)?;
        let fixture = Fixture {
            system: path_string(&system)?, first: path_string(&first)?,
            second: path_string(&second)?, scratch: path_string(&scratch)?,
        };
        let cmd = format!("\"{}\" /d /c echo native-cmd>cmd.txt", path_string(&system.join("System32/cmd.exe"))?);
        fixture.execute(cmd, true, "CMD direct write")?;
        assert_eq!(fs::read_to_string(first.join("cmd.txt"))?.trim(), "native-cmd");

        // A real host listener, not a connection to an arbitrary closed port.
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let powershell = path_string(&system.join("System32/WindowsPowerShell/v1.0/powershell.exe"))?;
        let script = format!(r#"
$ErrorActionPreference = 'Stop'
$a = {}
$b = {}
$outside = {}
function Denied([scriptblock] $action) {{
    try {{ & $action; }} catch {{
        if ($_.Exception.GetBaseException() -is [UnauthorizedAccessException]) {{ return }}
        throw
    }}
    throw 'Unexpected permitted filesystem access'
}}
if ([IO.File]::ReadAllText([IO.Path]::Combine($a,'original.txt')) -ne 'original') {{ throw 'Wrong original' }}
[IO.File]::WriteAllText([IO.Path]::Combine($a,'original.txt'),'edited')
$dir = [IO.Path]::Combine($b,'generated')
[void][IO.Directory]::CreateDirectory($dir)
[IO.File]::WriteAllText([IO.Path]::Combine($dir,'a.txt'),'generated')
[IO.Directory]::Move($dir,[IO.Path]::Combine($a,'moved'))
[IO.File]::Delete([IO.Path]::Combine($a,'moved','a.txt'))
[IO.Directory]::Delete([IO.Path]::Combine($a,'moved'))
Denied {{ [void][IO.File]::ReadAllText($outside) }}
Denied {{ [IO.File]::WriteAllText($outside,'unexpected') }}
Denied {{ [IO.File]::Delete($outside) }}
$tcp = New-Object Net.Sockets.TcpClient
try {{ $tcp.Connect('127.0.0.1',{}); throw 'Host loopback unexpectedly allowed' }}
catch {{ if ($_.Exception.GetBaseException() -isnot [Net.Sockets.SocketException]) {{ throw }} }}
finally {{ $tcp.Dispose() }}
exit 0
"#, ps_quote(&first)?, ps_quote(&second)?, ps_quote(&outside)?, port);
        fixture.execute(encoded_powershell(&powershell, &script), true, "PowerShell direct mutations and confinement")?;
        assert_eq!(fs::read(&original)?, b"edited");
        assert_eq!(fs::read(&outside)?, b"outside");
        assert!(!first.join("moved").exists() && !second.join("generated").exists());

        let readonly = format!(r#"
$ErrorActionPreference = 'Stop'
$p = {}
if ([IO.File]::ReadAllText($p) -ne 'edited') {{ throw 'Read-only positive check failed' }}
try {{ [IO.File]::WriteAllText($p,'unexpected') }}
catch {{ if ($_.Exception.GetBaseException() -is [UnauthorizedAccessException]) {{ exit 0 }}; throw }}
throw 'Read-only write unexpectedly permitted'
"#, ps_quote(&original)?);
        fixture.execute(encoded_powershell(&powershell, &readonly), false, "PowerShell read-only policy")?;
        assert_eq!(fs::read(&original)?, b"edited");
        assert_eq!(acl_snapshot(&system, &inspected)?, before, "Host ACL changed");
        listener.set_nonblocking(true)?;
        assert!(listener.accept().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock), "Host listener reached");
        println!("PSEC_PROBE_PASSED: direct roots, read-only policy, outside denial, host loopback denial, unchanged sampled ACLs");
        Ok(())
    }
}
