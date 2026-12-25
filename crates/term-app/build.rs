fn main() {
    println!("cargo:rerun-if-changed=../../assets/AppIcon.ico");
    // The system it is made for, which is not always the one it is made on.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/AppIcon.ico");
        res.set("ProductName", "Tact");
        res.set(
            "FileDescription",
            "Tact - Native GPU Terminal & SSH Workstation",
        );
        res.set("OriginalFilename", "tact.exe");
        res.set("LegalCopyright", "Copyright (c) Tact");
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows icon resource: {err}");
        }
        // The pages are drawn by functions that call each other very deeply. On a Mac there are
        // 8 MB for that, on Windows only 1 MB unless a program asks for more.
        if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        }
    }
}
