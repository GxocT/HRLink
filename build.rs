fn main() {
    #[cfg(windows)]
    {
        let mut resources = winresource::WindowsResource::new();
        resources.set_icon("assets/hrlink.ico");
        if let Err(error) = resources.compile() {
            println!("cargo:warning=could not embed the Windows icon: {error}");
        }
    }
}
