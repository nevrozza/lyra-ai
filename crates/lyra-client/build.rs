#[cfg(feature = "react-ui")]
mod frontend_build { include!("../../frontend/build-assets.rs"); }

fn main() {
    #[cfg(feature = "react-ui")]
    frontend_build::embed();
}
