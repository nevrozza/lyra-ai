mod frontend_build { include!("../../frontend/build-assets.rs"); }

fn main() {
    frontend_build::embed();
}
