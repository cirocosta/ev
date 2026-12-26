
#[cfg(test)]
mod dot_projection_probe {
    use super::*;
    use crate::row::model::{Fold,Span,SpanStyle,TextBlock};
    use crate::RowId;
    use ev_gauge::alloc::{Counting,thread_counts};
    use std::time::Instant;
    #[global_allocator]
    static ALLOC: Counting=Counting;
    #[test]
    fn history_projection_cost() {
        let key=SessionKey::new("alpha","old");
        let mut source=SessionSnap::connecting(Arc::from("old"));
        source.closed=true;
        Arc::make_mut(&mut source.facts).assistant=Some(Arc::new(ev_protocol::Assistant{chapter:1,..Default::default()}));
        let next=Arc::new(ev_protocol::Assistant{chapter:2,previous:Some("old".into()),..Default::default()});
        let ratio=std::env::var("DOT_SPAN_SHELL_EVERY").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(100);
        let rows=10_000usize;
        source.rows=(0..rows).map(|i| {
            let shell=ratio!=0 && i%ratio==0;
            let spans:Arc<[Span]>=Arc::from([Span{range:0..5,style:SpanStyle(SpanStyle::BOLD),link:None,target:None},Span{range:6..10,style:SpanStyle(SpanStyle::LINK),link:Some("ref".into()),target: if shell {Some(Arc::new(LinkTarget::Shell{id:"s".into(),row:None}))}else{None}}]);
            Row{id:RowId(i as u64+1),rev:0,depth:1,fold:Fold::None,body:Arc::new(RowBody::Text(TextBlock{role:Role::Answer,kind:BlockKind::Paragraph,indent:0,blank_lines_before:0,spans,text:"hello word".into(),live:false,interrupted:false,from_voice:false,opens:true,answer_seq:None}))}
        }).collect();
        let rounds=std::env::var("DOT_SPAN_ROUNDS").ok().and_then(|s|s.parse::<usize>().ok()).unwrap_or(100);
        assert!(ev_gauge::alloc::installed());let mut samples=Vec::with_capacity(rounds);let mut allocations=Vec::with_capacity(rounds);let mut bytes=Vec::with_capacity(rounds);let mut shared=0;
        for n in 0..rounds+2 {
            let mut history=History{oldest:Some(Arc::clone(&next)),..History::default()};
            let before=thread_counts();let start=Instant::now();assert!(history.prepend(&key,&source));let elapsed=start.elapsed();let after=thread_counts();
            if n>=2 {samples.push(elapsed.as_nanos());allocations.push(after.0-before.0);bytes.push(after.1-before.1);}
            assert_eq!(history.prefix,rows);assert_eq!(history.view.len(),rows);
            // Validate every row once, outside the timed region. Shell labels
            // lose their targets; all other span content must be unchanged.
            if n==0 {for (i,(old,new)) in source.rows.iter().zip(history.view.iter()).enumerate(){
                let RowBody::Text(a)=&*old.body else{panic!()};let RowBody::Text(b)=&*new.body else{panic!()};
                assert_eq!(a.text,b.text);assert_eq!(new.depth,0);assert_eq!(a.spans[0],b.spans[0]);
                if ratio!=0 && i%ratio==0 {assert!(b.spans[1].link.is_none());assert!(b.spans[1].target.is_none());}else{assert_eq!(a.spans[1],b.spans[1]);}
                shared+=usize::from(Arc::ptr_eq(&a.spans,&b.spans));
            }}
            std::hint::black_box(history);
        }
        samples.sort_unstable();allocations.sort_unstable();bytes.sort_unstable();
        println!("ratio={ratio} rows={rows} rounds={rounds} p50_ns={} p95_ns={} p99_ns={} allocs={} bytes={} shared={shared} exact_semantics=true",samples[rounds/2],samples[rounds*95/100],samples[rounds*99/100],allocations[rounds/2],bytes[rounds/2]);
    }
}
