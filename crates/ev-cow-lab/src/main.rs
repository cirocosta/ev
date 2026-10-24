#[cfg(target_os = "linux")]
mod live;
#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() {
    if let Err(error) = live::run().await {
        eprintln!(
            "COW_FAILURE {}",
            serde_json::json!({"error":error.to_string(),"backing":"retained on failure"})
        );
        std::process::exit(1);
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("COW lab requires Linux");
    std::process::exit(2);
}
