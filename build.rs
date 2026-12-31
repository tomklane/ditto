fn main() {
    #[cfg(windows)]
    {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico");
        r.set("ProductName", "DITTO");
        r.set("FileDescription", "DITTO");
        if let Err(e) = r.compile() {
            println!("cargo:warning=no icon in the exe: {e}");
        }
    }
}
