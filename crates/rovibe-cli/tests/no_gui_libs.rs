//! Plan §3.1: the CLI and the MCP server must not load any graphical library.

#[test]
fn rovibe_binary_links_no_gui_library() {
    let bin = env!("CARGO_BIN_EXE_rovibe");
    let out = std::process::Command::new("ldd")
        .arg(bin)
        .output()
        .expect("ldd must be installed");
    let libs = String::from_utf8_lossy(&out.stdout).to_lowercase();
    assert!(libs.contains("libc.so"), "unexpected ldd output: {libs}");
    for forbidden in [
        "gtk",
        "adwaita",
        "vte",
        "gstreamer",
        "gdk",
        "wayland",
        "libx11",
        "cairo",
        "pango",
        "epoxy",
        "libgl",
    ] {
        assert!(
            !libs.contains(forbidden),
            "`rovibe` links {forbidden}:\n{libs}"
        );
    }
}
