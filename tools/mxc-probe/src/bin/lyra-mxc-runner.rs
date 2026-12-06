//! Candidate Windows command launcher. The host must authorize the request
//! and attach this process to its kill-on-close job before releasing the gate.
//! Not wired to Work or distributed as a production backend yet.
#[cfg(not(windows))]
fn main() { std::process::exit(78); }

#[cfg(windows)]
fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("MXC launcher: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
fn run() -> lyra_mxc_probe::Result<i32> {
    use lyra_mxc_probe::{LaunchSpec, REQUEST_ENV, START_GATE, launch_request, native_available, require_native};
    use mxc_sdk::v1::{self, SpawnExtendedOptions, SpawnStdio, WaitResult};
    use std::{fs::File, io::Read, mem::ManuallyDrop, os::windows::io::{AsRawHandle, FromRawHandle}};

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 1 { return Err("Expected exactly --probe, --probe-internet, --probe-host-network or --launch".into()); }
    if args[0] == "--probe" {
        return Ok(if native_available()? { 0 } else { 78 });
    }
    if args[0] == "--probe-internet" {
        return Ok(if lyra_mxc_probe::internet_available()? { 0 } else { 78 });
    }
    if args[0]=="--probe-host-network"{
        return Ok(if lyra_mxc_probe::host_network_available()?{0}else{78});
    }
    if args[0] != "--launch" { return Err("Unknown launcher operation".into()); }
    // Read exactly one byte directly from the inherited pipe. Stdin's
    // buffered reader could consume workload input which follows the gate.
    let stdin = std::io::stdin();
    let raw = stdin.as_raw_handle();
    if raw.is_null() || raw as isize == -1 { return Err("Missing startup gate".into()); }
    // Borrow the inherited handle without closing it; MXC inherits stdio.
    let mut pipe = ManuallyDrop::new(unsafe { File::from_raw_handle(raw) });
    let mut gate = [0u8; 1];
    pipe.read_exact(&mut gate)?;
    if gate != [START_GATE] { return Err("Invalid startup gate".into()); }

    let encoded = std::env::var(REQUEST_ENV).map_err(|_| "Missing host request")?;
    if encoded.len() > 64 * 1024 { return Err("Oversized host request".into()); }
    let spec: LaunchSpec = serde_json::from_str(&encoded).map_err(|_| "Invalid host request")?;
    let request = launch_request(&spec)?;
    require_native(&request)?;

    let mut options = SpawnExtendedOptions::default();
    options.stdio = SpawnStdio::Inherit;
    let mut child = v1::spawn_with_extended_options(request, options)?;
    // The SDK owns the native process/container. The outer host still owns
    // cancellation and the complete job; that contract must be tested before
    // this candidate is advertised to Work.
    match child.wait()? {
        WaitResult::Exited(code) => Ok(code),
        WaitResult::TimedOut => Err("MXC command timed out".into()),
    }
}
