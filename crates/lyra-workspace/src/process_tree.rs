use std::{io, process::ExitStatus};
use tokio::process::{Child, Command};

#[cfg(unix)]
mod platform {
    use super::*;

    pub const SHELL: &str = "/bin/sh";

    pub fn shell(script: &str) -> io::Result<Command> {
        let mut command = Command::new(SHELL);
        command
            .args(["-c", script])
            .stdin(std::process::Stdio::null())
            .process_group(0);
        Ok(command)
    }

    pub async fn start(_: &mut Child, _: &str) -> io::Result<()> {
        Ok(())
    }

    pub struct Tree(libc::pid_t);

    impl Tree {
        pub fn attach(child: &Child) -> io::Result<Self> {
            child
                .id()
                .map(|pid| Self(pid as libc::pid_t))
                .ok_or_else(|| io::Error::other("Missing command PID"))
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            // The shell has its own process group, including its children.
            unsafe {
                libc::kill(-self.0, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{path::PathBuf, process::Stdio, ptr};
    use tokio::io::AsyncWriteExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::CREATE_NO_WINDOW,
        },
    };

    pub const SHELL: &str = "Windows PowerShell";

    pub fn shell(_: &str) -> io::Result<Command> {
        let root = std::env::var_os("SystemRoot")
            .ok_or_else(|| io::Error::other("Missing Windows SystemRoot"))?;
        let exe = PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let mut command = Command::new(exe);
        // Wait for stdin before evaluating any project code. The Job Object is attached first.
        command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
            "[Console]::InputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding; & ([scriptblock]::Create([Console]::In.ReadToEnd())); $succeeded = $?; if ($LASTEXITCODE) { exit $LASTEXITCODE }; if (!$succeeded) { exit 1 }"])
            .stdin(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
        Ok(command)
    }

    pub async fn start(child: &mut Child, script: &str) -> io::Result<()> {
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(script.as_bytes()).await?;
        stdin.shutdown().await
    }

    pub struct Tree(HANDLE);

    // This unique handle is safe to close from any thread.
    unsafe impl Send for Tree {}

    impl Tree {
        pub fn attach(child: &Child) -> io::Result<Self> {
            let process = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("Missing command handle"))?;
            unsafe {
                let handle = CreateJobObjectW(ptr::null(), ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let tree = Self(handle);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&limits).cast(),
                    size_of_val(&limits) as u32,
                ) == 0
                    || AssignProcessToJobObject(handle, process) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(tree)
            }
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Release a trusted MXC launcher only after its outer Job Object is attached.
/// This byte is not model input and never reaches the sandboxed PowerShell.
pub(crate) async fn release_native_gate(stdin: &mut tokio::process::ChildStdin) -> io::Result<()> {
    #[cfg(windows)]
    {
        use tokio::io::AsyncWriteExt;
        stdin.write_all(&[crate::mxc::START_GATE]).await?;
        stdin.flush().await
    }
    #[cfg(not(windows))]
    {
        let _ = stdin;
        Err(io::Error::other("Native startup gate is Windows-only"))
    }
}

pub use platform::Tree;
pub use platform::SHELL;
pub(crate) use platform::{shell, start};

pub struct ManagedChild {
    child: Child,
    _tree: Tree,
}

impl ManagedChild {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        command.kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn()?;
        let tree = Tree::attach(&child)?;
        Ok(Self { child, _tree: tree })
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    // Blocking worker only. Confirm the old process exits before starting a replacement.
    pub fn terminate_and_wait(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_some() { return Ok(()); }
        self.child.start_kill()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if self.child.try_wait()?.is_some() { return Ok(()); }
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Engine did not exit"));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
