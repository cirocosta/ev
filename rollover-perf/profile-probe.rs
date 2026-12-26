
#[test]
fn dot_previous_exchange_cost() {
    use ev_protocol::authority::ReplayTarget;
    use std::time::Instant;
    let root=PathBuf::from(std::env::var("DOT_HISTORY_ROOT").expect("owned temp root"));
    let mode=std::env::var("DOT_HISTORY_MODE").unwrap();
    let mib:usize=std::env::var("DOT_HISTORY_MIB").unwrap().parse().unwrap();
    if mode=="prepare" {
        assert!(!root.exists()); fs::create_dir(&root).unwrap();
        let manager=open(&root); let first=get(&manager,CHAPTER_BYTES); let id=first.id();
        let input="a".repeat(32);
        record(&first,"input","input",json!({"id":input,"text":"which color?","mode":"queue"}));
        record(&first,"turn.start","turn_start",json!({"id":"t1"}));
        record(&first,"message","message",json!({"input":input,"role":"user","text":"which color?"}));
        record(&first,"message","message",json!({"role":"assistant","text":"blue"}));
        // Sparse recent chat followed by large, non-answer commentary records.
        // Actual valid append through the real session-owned journal.
        let filler="x".repeat(256<<10);
        for _ in 0..mib*4 { record(&first,"message","message",json!({"role":"assistant","phase":"commentary","text":filler})); }
        record(&first,"turn.end","turn_end",json!({"id":"t1","status":"done"}));
        let next=get(&manager,1); assert_ne!(next.id(),id);
        let bytes=fs::metadata(root.join("sessions").join(format!("{id}.jsonl"))).unwrap().len();
        fs::write(root.join("fixture-info"),format!("{id}\n{}\n{bytes}\n",next.id())).unwrap();
        manager.shutdown().unwrap();
        println!("prepared={mib} actual_bytes={bytes}");return;
    }
    let info=fs::read_to_string(root.join("fixture-info")).unwrap();let mut it=info.lines();let previous=it.next().unwrap();let id=it.next().unwrap();let bytes=it.next().unwrap();
    let repeats:usize=std::env::var("DOT_HISTORY_REPEATS").ok().and_then(|s|s.parse().ok()).unwrap_or(1);
    for _ in 0..repeats {
    let manager=open(&root); let session=get(&manager,CHAPTER_BYTES);assert_eq!(session.id(),id);assert!(manager.loaded(previous).is_none());
    let folds=manager.passive.folds();
    let start=Instant::now();let (req,count)=session.request_without_tools(ReplayTarget::Text);let cold=start.elapsed();
    let new_folds=manager.passive.folds()-folds;
    assert_eq!(count,0);assert_eq!(req.messages.iter().map(|m|(m.role.as_str(),m.text.as_str())).collect::<Vec<_>>(),[("user","which color?"),("assistant","blue")]);
    assert!(manager.loaded(previous).is_none());
    let mut warm=Vec::with_capacity(1000);
    for _ in 0..1000 { let now=Instant::now();let (request,count)=session.request_without_tools(ReplayTarget::Text); warm.push(now.elapsed().as_nanos()); assert_eq!(count,0);assert_eq!(request.messages.len(),2); assert_eq!(request.messages[1].text,"blue");std::hint::black_box(request); }
    warm.sort_unstable();assert_eq!(manager.passive.folds()-folds,new_folds);
    println!("actual_bytes={bytes} cold_us={:.3} new_folds={new_folds} warm_p50_ns={} warm_p95_ns={} warm_p99_ns={}",cold.as_secs_f64()*1e6,warm[500],warm[950],warm[990]);
    manager.shutdown().unwrap();
    }
}
