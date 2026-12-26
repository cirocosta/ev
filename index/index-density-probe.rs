
#[test]
#[ignore = "manual owned journal benchmark"]
fn dot_loaded_predecessor_read_wait() {
    use ev_protocol::authority::ReplayTarget;
    use std::{sync::atomic::{AtomicBool, Ordering},time::{Duration, Instant}};
    let root=PathBuf::from(std::env::var("DOT_HISTORY_ROOT").expect("owned synthetic journal"));
    let info=fs::read_to_string(root.join("fixture-info")).unwrap();let mut it=info.lines();let previous=it.next().unwrap();let id=it.next().unwrap();let bytes=it.next().unwrap();
    let manager=open(&root);let session=get(&manager,CHAPTER_BYTES);assert_eq!(session.id(),id);
    let predecessor=manager.get(previous).unwrap();assert!(manager.loaded(previous).is_some());assert!(!lock(&predecessor.inner).unloaded);
    let (handles, capacity) = {let guard=lock(&predecessor.inner);(guard.state.assistant_chat.len(),guard.state.assistant_chat.capacity())};println!("candidate_handles={handles} index_bytes={}",capacity*std::mem::size_of::<u64>());
    let ready=AtomicBool::new(false);let done=AtomicBool::new(false);
    let (req,count,elapsed,wait,samples)=std::thread::scope(|scope| {
        let observer=scope.spawn(|| {
            let mut max=Duration::ZERO;let mut samples=0usize;
            while !done.load(Ordering::Acquire) {
                let start=Instant::now();let guard=lock(&predecessor.inner);let elapsed=start.elapsed();drop(guard);
                max=max.max(elapsed);samples+=1;ready.store(true,Ordering::Release);
                std::thread::sleep(Duration::from_micros(50));
            }
            (max,samples)
        });
        while !ready.load(Ordering::Acquire) {std::thread::yield_now();}
        let start=Instant::now();let (req,count)=session.request_without_tools(ReplayTarget::Text);let elapsed=start.elapsed();
        done.store(true,Ordering::Release);let (wait,samples)=observer.join().unwrap();(req,count,elapsed,wait,samples)
    });
    assert_eq!(count,0);assert_eq!(req.messages.iter().map(|m|(m.role.as_str(),m.text.as_str())).collect::<Vec<_>>(),[("user","which color?"),("assistant","blue")]);
    println!("actual_bytes={bytes} request_us={:.3} max_reader_lock_wait_us={:.3} observer_acquisitions={samples}",elapsed.as_secs_f64()*1e6,wait.as_secs_f64()*1e6);
    manager.shutdown().unwrap();
}
