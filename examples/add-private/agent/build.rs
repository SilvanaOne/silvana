fn main() -> std::io::Result<()> {
    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(&["../../../proto/silvana/state/v1/state.proto"], &["../../../proto"])
}
