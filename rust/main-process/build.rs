fn main() {
    let compiler = std::process::Command::new(std::env::var_os("RUSTC").unwrap())
        .arg("--version")
        .output()
        .expect("read Rust compiler version");
    assert!(compiler.status.success());
    let version = std::str::from_utf8(&compiler.stdout).unwrap().trim();
    println!("cargo:rustc-env=NETNEXUS_RUSTC={version}");
    println!("cargo:rustc-check-cfg=cfg(has_web_assets)");
    println!("cargo:rerun-if-changed=../../dist-rust");
    if std::path::Path::new("../../dist-rust/index.html").exists() {
        println!("cargo:rustc-cfg=has_web_assets");
    } else {
        println!("cargo:warning=Run npm run build:rust-ui before starting the application");
    }
}
