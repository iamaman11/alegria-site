use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if matches!(std::env::var("CARGO_CFG_TARGET_ENV").as_deref(), Ok("msvc")) {
        // The command metadata and async dispatcher exceed the default
        // 1 MiB main-thread reserve in native Windows debug builds.
        println!("cargo:rustc-link-arg-bin=cli_tools=/STACK:8388608");
    }
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let proto_dir = manifest_dir.join("../../../analytics_lab/proto");
    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(&[proto_dir.join("analytics.proto")], &[proto_dir])?;
    Ok(())
}
