fn main() {
    println!("cargo:rerun-if-changed=Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        for arg in [
            "-sectcreate",
            "__TEXT",
            "__info_plist",
            &format!("{manifest}/Info.plist"),
        ] {
            println!("cargo:rustc-link-arg=-Xlinker");
            println!("cargo:rustc-link-arg={arg}");
        }
    }
}
