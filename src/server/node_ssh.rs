//! Legacy OpenSSH stream adapter. No workspace policy, MCP dispatch or
//! provider ownership lives here. Keep this isolated until paired mode is verified.
use std::{io, process::Stdio, time::Duration};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use super::{invalid, valid_alias, MAX_FRAME};

pub(super) struct Stream {
    child: tokio::process::Child,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
}

impl Stream {
    pub(super) fn connect(alias: &str) -> io::Result<Self> {
        if !valid_alias(alias) {
            return Err(invalid("Use a named OpenSSH Host alias"));
        }
        // The user configures HostName, User, IdentityFile and RemoteCommand in
        // their local SSH configuration. Never disable host-key verification.
        let mut command = tokio::process::Command::new("ssh");
        if alias == crate::server::pairing::TUNNEL { return Err(invalid("Tunnel alias is not a Node")); }
        crate::server::pairing::configure(&mut command, alias)?;
        let mut child = command.args(["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
                "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
                "-o", "ForwardAgent=no", "-o", "ForwardX11=no", "-o", "ClearAllForwardings=yes",
                "-o", "ControlMaster=no", "-o", "ControlPath=none", "-o", "ControlPersist=no",
                "-o", "PermitLocalCommand=no", "-o", "ForkAfterAuthentication=no",
                "-o", "UpdateHostKeys=no", "-o", "EscapeChar=none", "--", alias])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit())
            .kill_on_drop(true).spawn()?;
        let input = child.stdin.take().ok_or_else(|| invalid("Missing SSH input"))?;
        let output = child.stdout.take().ok_or_else(|| invalid("Missing SSH output"))?;
        Ok(Self { child, input, output: BufReader::new(output) })
    }

    pub(super) async fn exchange(&mut self, frame: &[u8], deadline: Duration) -> io::Result<Value> {
        tokio::time::timeout(deadline, async {
            self.input.write_all(frame).await?;
            self.input.flush().await?;
            let mut response = Vec::new();
            let count = (&mut self.output).take((MAX_FRAME + 1) as u64)
                .read_until(b'\n', &mut response).await?;
            if count == 0 || count > MAX_FRAME || response.last() != Some(&b'\n') {
                return Err(invalid("Lost or invalid Node response; inspect actual workspace before retrying"));
            }
            Ok(serde_json::from_slice::<Value>(&response)?)
        }).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut,
            "Node response timed out; inspect actual workspace before retrying"))?
    }

    pub(super) async fn close(mut self) -> io::Result<()> {
        self.input.shutdown().await?;
        drop(self.input);
        let status = tokio::time::timeout(Duration::from_secs(5), self.child.wait())
            .await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH did not exit after EOF"))??;
        if status.success() { Ok(()) } else { Err(io::Error::other(format!("SSH exited with {status}"))) }
    }
}
