
#[cfg(test)]
mod dot_find_probe {
    use super::*;
    use ev_gauge::alloc::{Counting,thread_counts};
    use std::{cell::Cell,time::Instant};
    #[global_allocator]
    static PROBE: Counting=Counting;
    #[test]
    fn dot_find_cap_probe() {
        let mode=std::env::var("DOT_FIND_WORKLOAD").unwrap_or_else(|_| "dense".into());
        let rounds=std::env::var("DOT_FIND_ROUNDS").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(16);
        let text=if mode=="dense"{"é".repeat(1_000_000)}else{("x".repeat(998)+"é").repeat(2000)};
        let expected=if mode=="dense"{100_000}else{2000};
        let buffer=Buffer::new(&text);
        let snapshot=buffer.snapshot();
        let mut all=Vec::new();
        for n in 0..rounds+2 {
            let polls=Cell::new(0);
            let cancelled=||{polls.set(polls.get()+1);false};
            let before=thread_counts();
            let start=Instant::now();
            let ranges=FIND_FUNCTION;
            let ns=start.elapsed().as_nanos();
            let after=thread_counts();
            assert_eq!(ranges.len(),expected);
            assert!(ranges.iter().enumerate().all(|(i,r)| {
                let from=if mode=="dense" {i*2}else{i*1000+998};
                *r== (from..from+2)
            }));
            if n>=2 {all.push((ns,after.0-before.0,after.1-before.1,ranges.capacity(),polls.get()));}
            std::hint::black_box(ranges);
        }
        all.sort_by_key(|x|x.0);
        let p50=all[all.len()/2];let p95=all[all.len()*95/100];let p99=all[all.len()*99/100];
        assert!(all.iter().all(|r|r.1==p50.1 && r.2==p50.2 && r.3==p50.3 && r.4==p50.4));
        println!("mode={mode} bytes={} rounds={rounds} p50_ns={} p95_ns={} p99_ns={} allocations={} requested_bytes={} result_capacity={} cancellation_polls={}",text.len(),p50.0,p95.0,p99.0,p50.1,p50.2,p50.3,p50.4);
    }
}
