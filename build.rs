fn main() {
    println!("cargo:rerun-if-changed=assets/one-desktop.ico");
    println!("cargo:rerun-if-changed=assets/one-desktop.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("assets/one-desktop.ico", "1");
        res.set_manifest_file("assets/one-desktop.manifest");
        res.set("ProductName", "One Desktop");
        res.set("FileDescription", "One Desktop");
        res.set("CompanyName", "Cássio A. Maciel");
        res.set("LegalCopyright", "Copyright (c) 2026 Cássio A. Maciel");
        if let Err(err) = res.compile_for("one-desktop") {
            panic!("failed to compile Windows resources: {err}");
        }
    }
}
