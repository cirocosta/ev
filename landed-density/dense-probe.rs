
#[test]
#[ignore = "manual owned journal density benchmark"]
fn dot_history_density() {
    use std::time::Instant;
    let root = PathBuf::from(std::env::var("DOT_HISTORY_ROOT").unwrap());
    let mode = std::env::var("DOT_HISTORY_MODE").unwrap();
    if mode == "prepare" {
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        let manager = open(&root);
        let first = get(&manager, CHAPTER_BYTES);
        let id = first.id();
        let input = "a".repeat(32);
        record(&first,"input","input",json!({"id":input,"text":"which color?","mode":"queue"}));
        record(&first,"turn.start","turn_start",json!({"id":"t1"}));
        record(&first,"message","message",json!({"input":input,"role":"user","text":"which color?"}));
        record(&first,"message","message",json!({"role":"assistant","text":"blue"}));
        let filler_size: usize = std::env::var("DOT_HISTORY_FILLER").unwrap().parse().unwrap();
        let filler = "x".repeat(filler_size);
        let path = root.join("sessions").join(format!("{id}.jsonl"));
        let target = 125_893_021u64;
        let mut count = 0;
        loop {
            let bytes = fs::metadata(&path).unwrap().len();
            if bytes >= target { break; }
            let n = ((target - bytes) / (filler_size as u64 + 128)).clamp(1,512) as usize;
            first.append_group(&mut lock(&first.inner), (0..n).map(|_| ("message", "message", json!({"role":"assistant","phase":"commentary","text":filler}))), AppendClass::Normal).unwrap();
            count += n;
        }
        record(&first,"turn.end","turn_end",json!({"id":"t1","status":"done"}));
        let next = get(&manager, 1);
        assert_ne!(next.id(), id);
        let bytes = fs::metadata(&path).unwrap().len();
        fs::write(root.join("fixture-info"), format!("{id}\n{}\n{bytes}\n",next.id())).unwrap();
        manager.shutdown().unwrap();
        println!("filler_size={filler_size} commentary_count={count} actual_bytes={bytes}");
        return;
    }
    let info = fs::read_to_string(root.join("fixture-info")).unwrap();
    let mut it=info.lines();
    let previous=it.next().unwrap();
    let manager=open(&root);
    let predecessor=manager.get(previous).unwrap();
    assert!(!lock(&predecessor.inner).unloaded);
    let mut times=Vec::new();
    let mut n=0;
    for _ in 0..31 {
        let (handles, elapsed)=manager.passive(previous, |summary,lines| {
            assert_eq!(summary.status,"closed");
            let start=Instant::now();
            let handles=lines.to_vec();
            (handles,start.elapsed())
        }).unwrap();
        n=handles.len();
        times.push(elapsed.as_nanos());
        std::hint::black_box(&handles);
        drop(handles);
    }
    times.sort_unstable();
    println!("handles={n} handle_array_bytes={} clone_p50_ns={} clone_p95_ns={}",n*std::mem::size_of::<bytes::Bytes>(),times[15],times[29]);
    manager.shutdown().unwrap();
}
