fn main() {
    println!("cargo:rerun-if-env-changed=EV_WORKER_BUNDLE_ID");
}
