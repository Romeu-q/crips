fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon.ico");
        res.set("ProductName", "Crips");
        res.set("FileDescription", "Crips - Clipador e gravador de jogos em Rust");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {e}");
        }
    }
}
