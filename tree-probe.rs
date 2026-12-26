
#[cfg(test)]
mod dot_tree_perf {
    use super::*;
    use ev_gauge::alloc::thread_counts;
    use std::time::Instant;
    fn entry(i:usize,status:SessionStatus,parent:Option<SessionKey>)->Arc<Summary>{
        Arc::new(Summary{key:SessionKey::new("fixture",&format!("row_{i:08}")),title:"Synthetic fixture".into(),status,updated_ms:i as i64,parent,depth:0,cwd:"/fixture".into(),activity:"".into(),last_turn:None,extra:None})
    }
    #[test]
    fn dot_archive_walk_probe(){
        let rounds=std::env::var("DOT_ARCHIVE_ROUNDS").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(100);
        let root=entry(0,SessionStatus::Idle,None);
        let mut rows=vec![Arc::clone(&root)];
        rows.extend((1..10000).map(|i|entry(i,SessionStatus::Idle,Some(root.key.clone()))));
        let expected:Vec<_>=rows.iter().rev().map(|s|s.key.clone()).collect();
        let view=View::new(rows,["fixture".to_owned()].into_iter().collect());
        let mut samples=Vec::new();
        for i in 0..rounds+2{
            let a=thread_counts();let t=Instant::now();
            let result=archive_tree(&view,&root.key).unwrap();
            let ns=t.elapsed().as_nanos();let b=thread_counts();
            assert_eq!(result,expected);
            if i>=2{samples.push((ns,b.0-a.0,b.1-a.1))}
        }
        samples.sort_by_key(|p|p.0);let p=samples[samples.len()/2];let q=samples[samples.len()*95/100];let r=samples[samples.len()*99/100];
        assert!(samples.iter().all(|x|x.1==p.1&&x.2==p.2));
        println!("mode=walk rows=10000 rounds={rounds} p50_ns={} p95_ns={} p99_ns={} allocations={} requested_bytes={}",p.0,q.0,r.0,p.1,p.2);
    }
    #[test]
    fn dot_archive_recheck_probe(){
        let mode=std::env::var("DOT_ARCHIVE_MODE").unwrap_or_else(|_|"unlisted".into());
        let rounds=std::env::var("DOT_ARCHIVE_ROUNDS").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(100);
        let mut rows:Vec<_>=(0..1000).map(|i|entry(i,SessionStatus::Closed,None)).collect();
        let targets:Arc<[SessionKey]>=rows.iter().map(|s|s.key.clone()).collect();
        let frozen:Arc<[Frozen]>=rows.iter().map(|s|Frozen::of(s)).collect();
        let machines:Arc<[Arc<str>]>=vec![Arc::<str>::from("fixture")].into();
        let plan=DeletePlan{targets,frozen,machines:Arc::clone(&machines),skipped:Vec::new(),subagents:0};
        rows.extend((1000..10000).map(|i|entry(i,SessionStatus::Closed,if mode=="unlisted"{Some(SessionKey::new("missing-fixture",&format!("unrelated_{i:08}")))}else{None})));
        let view=View::new(rows,["fixture".to_owned()].into_iter().collect());
        let mut samples=Vec::new();
        for i in 0..rounds+2{
            let a=thread_counts();let t=Instant::now();
            let result=recheck(&view,&machines,&plan);
            let ns=t.elapsed().as_nanos();let b=thread_counts();
            assert!(result.is_ok());
            if i>=2{samples.push((ns,b.0-a.0,b.1-a.1))}
        }
        samples.sort_by_key(|p|p.0);let p=samples[samples.len()/2];let q=samples[samples.len()*95/100];let r=samples[samples.len()*99/100];
        assert!(samples.iter().all(|x|x.1==p.1&&x.2==p.2));
        println!("mode={mode} rows=10000 targets=1000 rounds={rounds} p50_ns={} p95_ns={} p99_ns={} allocations={} requested_bytes={}",p.0,q.0,r.0,p.1,p.2);
    }
}
