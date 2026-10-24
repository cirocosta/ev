#![cfg(target_os = "linux")]
fn case(name: &str) {
    let binary = std::env::var_os("EV_COW_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ev-cow-lab").into());
    let status = std::process::Command::new(binary)
        .arg(name)
        .status()
        .unwrap();
    assert!(status.success(), "live case {name} failed: {status}");
}
macro_rules! live_test {
    ($name:ident) => {
        #[test]
        #[ignore = "requires explicit opt-in root in disposable ext4 Linux VM; owns private containerd"]
        fn $name() { case(stringify!($name)); }
    };
}
live_test!(fundamentals);
live_test!(crashes);
live_test!(daemon_restart);
live_test!(runtime_roots);
live_test!(file_apis);
live_test!(creation);
live_test!(parallel_retention);
live_test!(rust_builds);
