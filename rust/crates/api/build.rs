fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_web_assets)");
    println!("cargo:rerun-if-changed=../../../dist-rust");
    if std::path::Path::new("../../../dist-rust/index.html").exists() {
        println!("cargo:rustc-cfg=has_web_assets");
    } else {
        println!("cargo:warning=Run npm run build:rust-ui before starting the application");
    }
}
