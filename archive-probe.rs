
#[cfg(test)]
mod dot_archive_perf {
    use super::*;
    use ev_gauge::alloc::{Counting,thread_counts};
    use std::time::Instant;
    #[global_allocator]
    static PROBE:Counting=Counting;
    fn row(i:usize)->ArchiveRecord {
        ArchiveRecord{summary:Arc::new(Summary{key:SessionKey::new("fixture",&format!("row_{i:08}")),title:"Archive fixture".into(),status:SessionStatus::Closed,updated_ms:i as i64,parent:None,depth:0,cwd:"/fixture".into(),activity:"".into(),last_turn:None,extra:None}),offline:false}
    }
    #[test]
    fn dot_archive_snapshot_probe(){
        let mode=std::env::var("DOT_ARCHIVE_MODE").unwrap_or_else(|_|"same".into());
        let rounds=std::env::var("DOT_ARCHIVE_ROUNDS").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(100);
        let mut all:Vec<_>=(0..10000).map(row).collect();
        let mut haystacks=None;let blank:Arc<str>="  ".into();let spaces:Arc<str>=" \t".into();
        let mut before=snapshot(&all,&mut haystacks,&blank,1,&ArchiveSnap::default());
        let mut samples=Vec::new();
        for i in 0..rounds+2 {
            if mode=="changed"{all[5000].offline=!all[5000].offline;}
            let query=if i%2==0{&spaces}else{&blank};
            let a=thread_counts();let t=Instant::now();
            let after=snapshot(&all,&mut haystacks,query,(i+2) as u64,&before);
            let ns=t.elapsed().as_nanos();let b=thread_counts();
            assert_eq!(after.query,*query);assert_eq!(after.rows.len(),10000);assert_eq!(after.position(&all[5000].summary.key),Some(5000));
            assert_eq!(after.rows[5000].offline,all[5000].offline);
            if mode=="same"{assert!(after.changed.is_none()&&Arc::ptr_eq(&before.rows,&after.rows)&&Arc::ptr_eq(&before.index,&after.index));}
            else{assert_eq!(after.changed,Some((5000..5001,5000..5001)));}
            if i>=2{samples.push((ns,b.0-a.0,b.1-a.1));}
            before=after;
        }
        samples.sort_by_key(|p|p.0);let p=samples[samples.len()/2];let q=samples[samples.len()*95/100];let r=samples[samples.len()*99/100];
        assert!(samples.iter().all(|x|x.1==p.1&&x.2==p.2));
        println!("mode={mode} rows=10000 rounds={rounds} p50_ns={} p95_ns={} p99_ns={} allocations={} requested_bytes={}",p.0,q.0,r.0,p.1,p.2);
    }
}
