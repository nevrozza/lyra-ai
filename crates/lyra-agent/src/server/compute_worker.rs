//! Compute compatibility adapter around the shared Pi confinement layer.
use std::{io,path::PathBuf};
use lyra_workspace::pi_runtime;

pub(super) use pi_runtime::{Run,repair_local_history,run_windows_helper};

pub(super) struct Runtime(pi_runtime::Runtime);
impl Runtime {
    pub(super) fn new(root:PathBuf,entry:PathBuf)->io::Result<Self>{
        pi_runtime::Runtime::new(root,entry,&crate::data_directory()).map(Self)
    }
    pub(super) fn backend(&self)->&'static str{self.0.backend()}
    #[cfg(windows)]
    pub(super) fn local_command(&self)->tokio::process::Command{self.0.local_command()}
}
impl std::ops::Deref for Runtime{
    type Target=pi_runtime::Runtime;
    fn deref(&self)->&Self::Target{&self.0}
}
