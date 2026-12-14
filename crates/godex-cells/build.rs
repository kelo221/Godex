fn main() -> std::io::Result<()> {
    let dir = "../../upstream/codex/codex-rs/code-mode-protocol/src/grpc";
    let proto = format!("{dir}/codex.code_mode.v1.proto");
    println!("cargo:rerun-if-changed={proto}");
    let mut config = tonic_prost_build::Config::new();
    config
        .protoc_executable(protoc_bin_vendored::protoc_bin_path().map_err(std::io::Error::other)?);
    tonic_prost_build::configure()
        .build_server(false)
        .compile_with_config(config, &[proto.as_str()], &[dir])?;
    Ok(())
}
