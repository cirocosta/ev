//! Standalone std-only subprocess fixture, compiled by testutil without Cargo.
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::time::Duration;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(args.len(), 5);
    assert_eq!(args[1], "--id"); assert_eq!(args[3], "--api-sock");
    let id = &args[2];
    println!("pid={}", std::process::id());
    if id == &"7".repeat(32) { std::process::exit(7); }
    let listener = UnixListener::bind(&args[4]).unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut request = Vec::new(); let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).is_err() { break; }
            request.push(byte[0]); assert!(request.len() < 65536);
        }
        let text = String::from_utf8_lossy(&request);
        let size: usize = text.lines().find_map(|s| s.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
        let mut body = vec![0;size]; let _=stream.read_exact(&mut body);
        if id == &"2".repeat(32) { std::thread::sleep(Duration::from_secs(30)); continue; }
        let info = if text.starts_with("GET / ") {
            let version = if id == &"3".repeat(32) { "bad" } else { "1.17.0" };
            format!("{{\"id\":\"{id}\",\"state\":\"Not started\",\"vmm_version\":\"{version}\",\"app_name\":\"Firecracker\"}}")
        } else { String::new() };
        let status = if id == &"4".repeat(32) && text.starts_with("PUT /drives/data ") { 400 } else if info.is_empty() { 204 } else { 200 };
        let response = format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{info}", info.len());
        let _=stream.write_all(response.as_bytes());
    }
}
