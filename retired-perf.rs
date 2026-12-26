
#[test]
#[ignore = "manual synthetic volume-export timing"]
fn dot_retired_history_export_cost() {
    use std::io::{BufWriter, Write};
    use std::time::Instant;
    let fixture = Fixture::new();
    let session = fixture.create(&new_id(), &json!([])).unwrap();
    let info = session.info();
    let handle = text(&info["volume"], "handle").to_owned();
    fixture.close(&session);
    let id = new_id();
    let path = fixture.manager.path(&id);
    let mib: usize = std::env::var("DOT_RETIRED_MIB").unwrap().parse().unwrap();
    let count: usize = std::env::var("DOT_RETIRED_ROUNDS").unwrap_or_else(|_| "20".into()).parse().unwrap();
    let mut out = BufWriter::new(fs::File::create(&path).unwrap());
    let header = json!({"seq":1,"type":"session","time":crate::now(),"session":{
        "id":id,"cwd":fixture.source,"pod":{"provider":"docker"}
    }});
    writeln!(out,"{header}").unwrap();
    let filler = "x".repeat(256<<10);
    for i in 0..mib*4 {
        writeln!(out,"{}",json!({"seq":i+2,"type":"message","time":crate::now(),"message":{"role":"assistant","phase":"commentary","text":filler}})).unwrap();
    }
    out.flush().unwrap();drop(out);
    let bytes=fs::metadata(&path).unwrap().len();
    fixture.manager.exportable(&handle).unwrap();
    let mut samples=Vec::new();
    for _ in 0..count {
        let start=Instant::now();
        fixture.manager.exportable(&handle).unwrap();
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!("retired_bytes={bytes} records={} n={count} median_ns={} p95_ns={}",mib*4+1,samples[count/2],samples[(count-1)*95/100]);
    assert_eq!(fs::metadata(&path).unwrap().len(),bytes);
}
