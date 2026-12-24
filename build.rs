//! Put Info.plist inside the executable, so macOS treats Tilescape as a background agent (no Dock icon,
//! never brought to the front at launch) even when it is run outside Tilescape.app.
fn main() {
    let plist = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("config/Info.plist");
    println!("cargo:rerun-if-changed=config/Info.plist");
    println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
}
