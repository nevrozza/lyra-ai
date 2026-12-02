#[cfg(feature = "react-ui")]
mod frontend_build { include!("../../frontend/build-assets.rs"); }

fn main() {
    #[cfg(feature = "react-ui")]
    frontend_build::embed();
    println!("cargo:rerun-if-changed=lyra.rc");
    println!("cargo:rerun-if-changed=../../assets/lyra.ico");

    // Only the Windows agent executable embeds a Windows resource.
    if std::env::var("CARGO_CFG_TARGET_OS").ok().as_deref() != Some("windows") {
        return;
    }

    embed_resource::compile_for("lyra.rc", ["lyra-agent"], embed_resource::NONE)
        .manifest_required()
        .expect("could not embed the Lyra application icon");
}
