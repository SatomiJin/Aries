fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new().set_icon("assets/icon.ico").set("ProductName", "Aries").set("FileDescription", "Aries").compile().expect("embed icon");
}
