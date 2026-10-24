use ev_machine::cluster::Supervisor;
use ev_machine::runtime::Runtime;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Default)]
pub struct Fixture {
    directories: Vec<tempfile::TempDir>,
    runtimes: Vec<Arc<Runtime>>,
    supervisors: Vec<Supervisor>,
}
impl Fixture {
    pub fn private(&mut self) -> PathBuf {
        let dir = super::live::private();
        let path = dir.path().to_owned();
        self.directories.push(dir);
        path
    }
    pub fn runtime(&mut self, runtime: Runtime) -> Arc<Runtime> {
        let runtime = Arc::new(runtime);
        self.runtimes.push(runtime.clone());
        runtime
    }
    pub fn supervisor(&mut self, supervisor: Supervisor) -> Supervisor {
        self.supervisors.push(supervisor.clone());
        supervisor
    }
    async fn close(&self) -> bool {
        let mut clean = true;
        for supervisor in &self.supervisors {
            clean &= supervisor.close().await.is_ok();
        }
        for runtime in &self.runtimes {
            clean &= runtime.close().await.is_ok();
        }
        clean
    }
    fn retain(&mut self) {
        for dir in self.directories.drain(..) {
            eprintln!("retained uncertain live backing: {}", dir.keep().display());
        }
    }
}

// the caller is a synchronous test thread, never a Tokio executor thread. Keep
// the executor and backing owner outside unwinding async test bodies, so close
// can still drive supervisor tasks and join VMM reapers before recursive removal.
pub fn run(test: impl for<'a> FnOnce(&'a mut Fixture) -> Pin<Box<dyn Future<Output = ()> + 'a>>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut fixture = Fixture::default();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        executor.block_on(test(&mut fixture));
    }));
    let cleanup = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        executor.block_on(fixture.close())
    }));
    let clean = matches!(cleanup, Ok(true));
    if !clean {
        fixture.retain();
    }
    // even a cleanup error or panic cannot authorize deleting backing that a
    // failed owner might still reference.
    drop(fixture);
    drop(executor);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(clean, "live cleanup failed; backing retained");
}
