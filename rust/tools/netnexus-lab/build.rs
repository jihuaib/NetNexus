//! Compile the same telemetry schemas as the Electron registry without a system protoc.
use protox::prost::Message;
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let protos = PathBuf::from("../../../resources/grpc/protos");
    let files = [
        protos.join("huawei-grpc-dialout.proto"),
        protos.join("huawei-telemetry.proto"),
        protos.join("cisco-mdt-grpc-dialout.proto"),
        protos.join("cisco-telemetry.proto"),
        PathBuf::from("src/grpc-ifm.proto"),
    ];
    for f in &files {
        println!("cargo:rerun-if-changed={}", f.display());
    }
    let set = protox::compile(files, [protos, PathBuf::from("src")])?;
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("telemetry.bin"),
        set.encode_to_vec(),
    )?;
    Ok(())
}
