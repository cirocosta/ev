use std::{alloc::{GlobalAlloc,Layout,System}, hint::black_box, sync::{Arc,atomic::{AtomicU64,Ordering::Relaxed}}, time::Instant};
use rustc_hash::FxHashMap;
struct Count;
static ALLOCS:AtomicU64=AtomicU64::new(0);
static BYTES:AtomicU64=AtomicU64::new(0);
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self,l:Layout)->*mut u8{ALLOCS.fetch_add(1,Relaxed);BYTES.fetch_add(l.size() as u64,Relaxed);unsafe{System.alloc(l)}}
    unsafe fn dealloc(&self,p:*mut u8,l:Layout){unsafe{System.dealloc(p,l)}}
    unsafe fn realloc(&self,p:*mut u8,l:Layout,n:usize)->*mut u8{ALLOCS.fetch_add(1,Relaxed);BYTES.fetch_add(n as u64,Relaxed);unsafe{System.realloc(p,l,n)}}
}
#[global_allocator] static A:Count=Count;
// Same map/key/value and existing-key update as record_shell_calls, excluding
// the unchanged turn walk, time conversion and surrounding timeline work.
fn old(m:&mut FxHashMap<Arc<str>,Option<i64>>,id:&str,end:Option<i64>){m.insert(id.into(),end);}
fn new(m:&mut FxHashMap<Arc<str>,Option<i64>>,id:&str,end:Option<i64>){if let Some(known)=m.get_mut(id){*known=end;}else{m.insert(id.into(),end);}}
fn main(){
let args:Vec<_>=std::env::args().collect();
let mode=&args[1];let kind=&args[2];let rounds:usize=args[3].parse().unwrap();
let ids:Vec<String>=(0..256).map(|n|format!("call_{n:032x}")).collect();
let step:fn(&mut FxHashMap<Arc<str>,Option<i64>>,&str,Option<i64>)=if mode=="old"{old}else{new};
let mut m=FxHashMap::default();
if kind=="warm" {for id in &ids{m.insert(id.as_str().into(),None);}}
let a=ALLOCS.load(Relaxed);let b=BYTES.load(Relaxed);let start=Instant::now();
for r in 0..rounds{
if kind=="cold"{m=FxHashMap::default();}
for id in &ids{step(&mut m,black_box(id),black_box(Some(r as i64)));} 
black_box(&m);
assert_eq!(m.len(),ids.len());
}
let elapsed=start.elapsed().as_nanos();let a=ALLOCS.load(Relaxed)-a;let b=BYTES.load(Relaxed)-b;
assert!(ids.iter().all(|id|m.get(id.as_str())==Some(&Some(rounds as i64-1))));
println!("mode={mode} kind={kind} keys=256 rounds={rounds} ns={elapsed} allocations={a} requested_bytes={b}");
}
