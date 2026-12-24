fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/rustdroid-icon.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rustdroid-icon.ico");
        res.set("ProductName", "RustDroid");
        res.set("FileDescription", "RustDroid — Lightweight Single-Window Android APK Runner");
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows icon resource: {err}");
        }
    }
}
