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
    use lyra_mxc_probe::{build_request, encoded_powershell, native_available, path_string, require_native, Result};
    use mxc_sdk::v1::{self, WaitResult};
    use std::{fs, net::TcpListener, path::{Path, PathBuf}, process::Command};

    fn ps_quote(path: &Path) -> Result<String> {
        Ok(format!("'{}'", path_string(path)?.replace('\'', "''")))
    }

    fn acl_snapshot(system: &Path, paths: &[&Path]) -> Result<Vec<Vec<u8>>> {
        paths.iter().map(|path| {
            let output = Command::new(system.join("System32/icacls.exe")).arg(path).output()?;
            if !output.status.success() { return Err("Cannot inspect original fixture ACL".into()); }
            Ok(output.stdout)
        }).collect()
    }

    struct Fixture {
        system: PathBuf,
        first: PathBuf,
        second: PathBuf,
        scratch: PathBuf,
    }

    impl Fixture {
        fn execute(&self, command: String, writable: bool, label: &str) -> Result<()> {
            let request = build_request(&self.system, &[self.first.clone(), self.second.clone()],
                &self.scratch, command, writable, 20_000, false)?;
            require_native(&request)?;
            let output = v1::run(request, Default::default())?;
            println!("{label}: {:?}; warnings={:?}", output.outcome, output.warnings);
            if output.outcome != WaitResult::Exited(0) || !output.warnings.is_empty() {
                return Err(format!("{label}: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)).into());
            }
            Ok(())
        }
    }

    pub fn run() -> Result<()> {
        if !native_available()? {
            eprintln!("PSEC_UNAVAILABLE: host lacks native BaseContainer API; no command executed");
            std::process::exit(78);
        }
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
            system: system.clone(), first: first.clone(),
            second: second.clone(), scratch: scratch.clone(),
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
