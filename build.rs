fn main() {
    println!("cargo:rerun-if-changed=windows/lyra.rc");
    println!("cargo:rerun-if-changed=assets/lyra.ico");

    // Node mode is also built on macOS/Linux; Windows resources are not needed.
    if std::env::var("CARGO_CFG_TARGET_OS").ok().as_deref() != Some("windows") {
        return;
    }

    embed_resource::compile_for("windows/lyra.rc", ["lyra-agent"], embed_resource::NONE)
        .manifest_required()
        .expect("could not embed the Lyra application icon");
}
