//! Synthetic guest transport fixture, not ev guest service or readiness.
#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    use socket2::{Domain, SockAddr, Socket, Type};
    use std::io::{Read, Write};
    let listener = Socket::new(Domain::VSOCK, Type::STREAM, None)?;
    listener.bind(&SockAddr::vsock(u32::MAX, 52))?;
    listener.listen(16)?;
    loop {
        let (stream, _) = listener.accept()?;
        let result = (|| {
            let mut stream = &stream;
            stream.write_all(b"EV_VSOCK_HELLO\n")?;
            let mut bytes = [0; 8192];
            loop {
                let n = stream.read(&mut bytes)?;
                if n == 0 {
                    return Ok::<(), std::io::Error>(());
                }
                stream.write_all(&bytes[..n])?;
            }
        })();
        if let Err(error) = result {
            eprintln!("fixture connection: {error}");
        }
    }
}
#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("guest fixture requires Linux");
}
