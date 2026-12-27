fn main() -> Result<(), Box<dyn std::error::Error>> {

    println!("cargo:rerun-if-changed=proto/relay.proto");

    let mut config = tonic_prost_build::Config::new();

    config.protoc_executable(protoc_bin_vendored_win32::protoc_bin_path());

    tonic_prost_build::configure().compile_with_config(config, &["proto/relay.proto"], &["proto"])?;

    Ok(())
}
