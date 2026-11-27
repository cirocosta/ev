//! HTTP requests on private Unix sockets in CLI tests.
use std::io::{self, BufRead, BufReader};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

pub(crate) fn accept(listener: &UnixListener, expected: &str) -> BufReader<UnixStream> {
    let until = Instant::now() + Duration::from_secs(3);
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("expected {expected}: {error}"),
        }
    };
    // macOS inherits the listener's nonblocking mode on accepted sockets.
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    assert_eq!(line, format!("{expected} HTTP/1.1\r\n"));
    loop {
        let mut line = String::new();
        assert!(request.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            return request;
        }
    }
}
