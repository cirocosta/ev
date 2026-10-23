fn main() {
    println!("cargo:rerun-if-env-changed=EV_BUILD_OVERRIDE");
    let build = std::env::var("EV_BUILD_OVERRIDE")
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            std::process::Command::new("git")
                .args(["describe", "--always", "--dirty"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map_or_else(
                    || env!("CARGO_PKG_VERSION").to_owned(),
                    |output| String::from_utf8_lossy(&output.stdout).trim().to_owned(),
                )
        });
    println!("cargo:rustc-env=EV_BUILD={build}");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs/heads");
}
