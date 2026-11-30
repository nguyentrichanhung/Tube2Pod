fn main() {
    println!("cargo:rerun-if-changed=windows/tube2pod.manifest");
    println!("cargo:rerun-if-changed=assets/tube2pod.ico");
    #[cfg(windows)]
    {
        let version = std::env::var("CARGO_PKG_VERSION").unwrap();
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/tube2pod.ico");
        res.set_manifest_file("windows/tube2pod.manifest");
        res.set("ProductName", "Tube2Pod");
        res.set("FileDescription", "Tube2Pod");
        res.set("CompanyName", "Tube2Pod");
        res.set("LegalCopyright", "Apache-2.0");
        res.set("FileVersion", &version);
        res.set("ProductVersion", &version);
        res.compile().expect("compile Windows resources");
    }
}
