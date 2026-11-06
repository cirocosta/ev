//! process ownership and bounded local launch handoff.
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const LIMIT: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Request {
    Activate,
    Cluster(String),
    Local(String),
    Settings,
}

pub struct Scope {
    directory: PathBuf,
    identity: Vec<PathBuf>,
}

impl Scope {
    pub fn local() -> io::Result<Self> {
        let socket = absolute(ev_client::default_socket())?;
        let settings = absolute(crate::settings::store::path().map_err(io::Error::other)?)?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("HOME is missing"))?;
        let codex = std::env::var_os("CODEX_HOME")
            .filter(|s| !s.is_empty())
            .map_or_else(|| home.join(".codex"), PathBuf::from);
        let state = socket
            .parent()
            .ok_or_else(|| io::Error::other("socket has no parent"))?
            .to_path_buf();
        Self::new(
            &state,
            vec![socket, settings, absolute(codex)?, absolute(home)?],
        )
    }

    fn new(state: &Path, identity: Vec<PathBuf>) -> io::Result<Self> {
        // a stable name, not an authority: metadata also carries the full identity.
        let bytes = serde_json::to_vec(&identity)?;
        let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        });
        let parent = state.join("viewer-instances");
        private_directory(&parent)?;
        let directory = parent.join(format!("{hash:016x}"));
        private_directory(&directory)?;
        Ok(Self {
            directory,
            identity,
        })
    }
}

fn absolute(path: PathBuf) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    // resolve aliases even when the final file has not been created yet.
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        return Ok(absolute(parent.into())?.join(name));
    }
    Ok(path)
}

fn random_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        write!(token, "{byte:02x}").expect("write to String");
    }
    Ok(token)
}

fn private_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::other("viewer directory is not a real directory"));
    }
    // a newly created file provides the effective owner's uid without platform FFI.
    let probe = path.join(format!(".owner-{}", random_token()?));
    let file = crate::workbench_store::private_options()
        .create_new(true)
        .open(&probe)?;
    let own = file.metadata()?;
    fs::remove_file(probe)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != own.uid() {
            return Err(io::Error::other("viewer directory belongs to another user"));
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn checked_file(path: &Path) -> io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::other("viewer endpoint file is not regular"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let parent = fs::metadata(path.parent().expect("endpoint parent"))?;
        if metadata.uid() != parent.uid() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("viewer endpoint file is not private"));
        }
    }
    File::open(path)
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    identity: Vec<PathBuf>,
    port: u16,
    token: String,
}
#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    request: Request,
}

pub enum Launch {
    Owner(Owner),
    Forwarded,
}

pub struct Owner {
    pub requests: async_channel::Receiver<Request>,
    address: SocketAddr,
    endpoint: PathBuf,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    _lease: File,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // only a connection wakes a blocked accept; without one, joining could hang quit.
        let woken = TcpStream::connect_timeout(&self.address, Duration::from_millis(100)).is_ok();
        if woken && let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = fs::remove_file(&self.endpoint);
    }
}

pub fn launch(scope: &Scope, request: Request) -> io::Result<Launch> {
    let lease_path = scope.directory.join("lease");
    match crate::workbench_store::private_options()
        .create_new(true)
        .open(&lease_path)
    {
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let lease = checked_file(&lease_path)?;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match lease.try_lock() {
            Ok(()) => return own(scope, lease).map(Launch::Owner),
            Err(fs::TryLockError::Error(e)) => return Err(e),
            Err(fs::TryLockError::WouldBlock) => (),
        }
        // only pre-delivery discovery/connect failures may be retried.
        if let Ok(endpoint) = read_endpoint(&scope.directory.join("endpoint")) {
            if endpoint.identity != scope.identity {
                return Err(io::Error::other("viewer endpoint identity mismatch"));
            }
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
            if let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(100))
            {
                stream.set_read_timeout(Some(TIMEOUT))?;
                stream.set_write_timeout(Some(TIMEOUT))?;
                let bytes = serde_json::to_vec(&Message {
                    token: endpoint.token,
                    request,
                })?;
                if bytes.len() > LIMIT {
                    return Err(io::Error::other("viewer request exceeds 4 KiB"));
                }
                // from the first write, failure is uncertain. never start a second viewer.
                let result = (|| {
                    stream.write_all(
                        &u32::try_from(bytes.len())
                            .expect("bounded frame")
                            .to_be_bytes(),
                    )?;
                    stream.write_all(&bytes)?;
                    let mut ack = [0];
                    stream.read_exact(&mut ack)?;
                    if ack != [1] {
                        return Err(io::Error::other("viewer rejected launch request"));
                    }
                    Ok(())
                })();
                return result.map(|()| Launch::Forwarded).map_err(|e: io::Error| {
                    io::Error::other(format!(
                        "viewer handoff failed; delivery may be uncertain (not retried): {e}"
                    ))
                });
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "existing viewer did not publish a reachable endpoint within 2 seconds",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_endpoint(path: &Path) -> io::Result<Endpoint> {
    let mut bytes = Vec::new();
    checked_file(path)?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other("oversized viewer endpoint"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn own(scope: &Scope, lease: File) -> io::Result<Owner> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let token = random_token()?;
    let metadata = Endpoint {
        identity: scope.identity.clone(),
        port: address.port(),
        token: token.clone(),
    };
    let bytes = serde_json::to_vec(&metadata)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other(
            "viewer configuration identity exceeds 4 KiB",
        ));
    }
    let endpoint = scope.directory.join("endpoint");
    // the lease protects replacement and cleanup; never follow a stale endpoint symlink.
    match fs::remove_file(&endpoint) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let mut file = crate::workbench_store::private_options()
        .create_new(true)
        .open(&endpoint)?;
    file.write_all(&bytes)?;
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let (send, requests) = async_channel::bounded(16);
    let worker = thread::Builder::new()
        .name("viewer-launches".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if done.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { break };
                let _ = accept(&mut stream, &token, &send);
            }
        });
    match worker {
        Ok(worker) => Ok(Owner {
            requests,
            address,
            endpoint,
            stop,
            worker: Some(worker),
            _lease: lease,
        }),
        Err(e) => {
            let _ = fs::remove_file(endpoint);
            Err(e)
        }
    }
}

fn accept(
    stream: &mut TcpStream,
    token: &str,
    send: &async_channel::Sender<Request>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let deadline = Instant::now() + TIMEOUT;
    let mut size = [0; 4];
    read_before(stream, &mut size, deadline)?;
    let size = u32::from_be_bytes(size) as usize;
    if size > LIMIT {
        return Err(io::Error::other("oversized viewer request"));
    }
    let mut bytes = vec![0; size];
    read_before(stream, &mut bytes, deadline)?;
    let message: Message = serde_json::from_slice(&bytes)?;
    let accepted = message.token == token
        && match &message.request {
            Request::Local(id) => crate::full_session_id(id),
            Request::Cluster(id) => !id.is_empty() && id.len() <= 256,
            _ => true,
        }
        && send.try_send(message.request).is_ok();
    stream.write_all(&[u8::from(accepted)])
}

// socket timeouts alone restart on each partial read; enforce a total frame deadline.
fn read_before(stream: &mut TcpStream, mut bytes: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "viewer request deadline"))?;
        stream.set_read_timeout(Some(remaining))?;
        let count = stream.read(bytes)?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete viewer request",
            ));
        }
        bytes = &mut bytes[count..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_and_lifecycle() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec!["config-a".into()]).unwrap();
        let owner = match launch(&scope, Request::Activate).unwrap() {
            Launch::Owner(owner) => owner,
            Launch::Forwarded => panic!("first launch must own"),
        };
        assert!(matches!(
            launch(&scope, Request::Local("a".repeat(32))).unwrap(),
            Launch::Forwarded
        ));
        assert_eq!(
            owner.requests.recv_blocking().unwrap(),
            Request::Local("a".repeat(32))
        );
        let endpoint = owner.endpoint.clone();
        assert!(endpoint.exists());
        drop(owner);
        assert!(!endpoint.exists());
        assert!(matches!(
            launch(&scope, Request::Activate).unwrap(),
            Launch::Owner(_)
        ));
    }

    #[test]
    fn oversized_identity_is_not_published() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec![PathBuf::from("a".repeat(LIMIT))]).unwrap();
        assert!(launch(&scope, Request::Activate).is_err());
        assert!(!scope.directory.join("endpoint").exists());
    }

    #[test]
    fn stale_endpoint_and_separate_identity() {
        let temp = tempfile::tempdir().unwrap();
        let a = Scope::new(temp.path(), vec!["a".into()]).unwrap();
        let b = Scope::new(temp.path(), vec!["b".into()]).unwrap();
        std::fs::write(a.directory.join("endpoint"), b"stale").unwrap();
        let first = launch(&a, Request::Activate).unwrap();
        let second = launch(&b, Request::Settings).unwrap();
        assert!(matches!(first, Launch::Owner(_)));
        assert!(matches!(second, Launch::Owner(_)));
    }
    fn owner(scope: &Scope) -> Owner {
        match launch(scope, Request::Activate).unwrap() {
            Launch::Owner(owner) => owner,
            Launch::Forwarded => panic!("expected owner"),
        }
    }

    fn send_raw(endpoint: &Endpoint, token: String, request: Request) -> u8 {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let bytes = serde_json::to_vec(&Message { token, request }).unwrap();
        stream
            .write_all(
                &u32::try_from(bytes.len())
                    .expect("bounded frame")
                    .to_be_bytes(),
            )
            .unwrap();
        stream.write_all(&bytes).unwrap();
        let mut ack = [0];
        stream.read_exact(&mut ack).unwrap();
        ack[0]
    }

    #[test]
    fn invalid_token_queue_full_and_oversized_frames() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec![]).unwrap();
        let owner = owner(&scope);
        let endpoint = read_endpoint(&owner.endpoint).unwrap();
        assert_eq!(send_raw(&endpoint, "wrong".into(), Request::Settings), 0);
        assert!(owner.requests.is_empty());
        for _ in 0..16 {
            assert_eq!(
                send_raw(&endpoint, endpoint.token.clone(), Request::Activate),
                1
            );
        }
        assert_eq!(
            send_raw(&endpoint, endpoint.token.clone(), Request::Activate),
            0
        );
        assert_eq!(owner.requests.len(), 16);
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream
            .write_all(&u32::try_from(LIMIT + 1).unwrap().to_be_bytes())
            .unwrap();
        assert!(stream.read_exact(&mut [0]).is_err());
        assert_eq!(owner.requests.len(), 16);
    }

    #[test]
    fn waits_for_publication_under_occupied_lease() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Arc::new(Scope::new(temp.path(), vec![]).unwrap());
        let lease = crate::workbench_store::private_options()
            .create_new(true)
            .open(scope.directory.join("lease"))
            .unwrap();
        lease.try_lock().unwrap();
        let other = scope.clone();
        let secondary = thread::spawn(move || launch(&other, Request::Settings));
        thread::sleep(Duration::from_millis(80));
        let owner = own(&scope, lease).unwrap();
        assert!(matches!(
            secondary.join().unwrap().unwrap(),
            Launch::Forwarded
        ));
        assert_eq!(owner.requests.recv_blocking().unwrap(), Request::Settings);
    }

    #[test]
    fn simultaneous_launches_elect_one_owner() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Arc::new(Scope::new(temp.path(), vec![]).unwrap());
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let scope = scope.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    barrier.wait();
                    launch(&scope, Request::Activate).unwrap()
                })
            })
            .collect();
        let launches: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        assert_eq!(
            launches
                .iter()
                .filter(|l| matches!(l, Launch::Owner(_)))
                .count(),
            1
        );
        let owner = launches
            .iter()
            .find_map(|l| match l {
                Launch::Owner(o) => Some(o),
                Launch::Forwarded => None,
            })
            .unwrap();
        assert_eq!(owner.requests.len(), 3);
    }

    #[test]
    fn lost_ack_is_not_retried() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec![]).unwrap();
        let lease = crate::workbench_store::private_options()
            .create_new(true)
            .open(scope.directory.join("lease"))
            .unwrap();
        lease.try_lock().unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            identity: vec![],
            port: listener.local_addr().unwrap().port(),
            token: "test".into(),
        };
        let mut file = crate::workbench_store::private_options()
            .create_new(true)
            .open(scope.directory.join("endpoint"))
            .unwrap();
        file.write_all(&serde_json::to_vec(&endpoint).unwrap())
            .unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut size = [0; 4];
            stream.read_exact(&mut size).unwrap();
            let mut bytes = vec![0; u32::from_be_bytes(size) as usize];
            stream.read_exact(&mut bytes).unwrap();
            // simulate acceptance followed by a lost acknowledgement.
            drop(stream);
            listener.set_nonblocking(true).unwrap();
            thread::sleep(Duration::from_millis(100));
            assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        });
        let Err(error) = launch(&scope, Request::Activate) else {
            panic!("handoff must fail");
        };
        assert!(
            error
                .to_string()
                .contains("delivery may be uncertain (not retried)")
        );
        worker.join().unwrap();
    }

    #[test]
    fn failed_wake_does_not_hang_drop() {
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec![]).unwrap();
        let mut owner = owner(&scope);
        // nothing listens on port 0, so the worker stays blocked in accept.
        owner.address.set_port(0);
        let endpoint = owner.endpoint.clone();
        drop(owner);
        assert!(!endpoint.exists());
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempfile::tempdir().unwrap();
        let scope = Scope::new(temp.path(), vec![]).unwrap();
        let owner = owner(&scope);
        assert_eq!(
            fs::metadata(&scope.directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&owner.endpoint).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(owner);
        fs::remove_file(scope.directory.join("lease")).unwrap();
        let target = temp.path().join("untouched");
        fs::write(&target, "user data").unwrap();
        symlink(&target, scope.directory.join("lease")).unwrap();
        assert!(launch(&scope, Request::Activate).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "user data");
    }
}
