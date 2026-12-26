mod key;
use std::{alloc::{GlobalAlloc,Layout,System},hint::black_box,sync::atomic::{AtomicU64,Ordering::Relaxed},time::Instant,fs};
struct Count;
static ALLOCS:AtomicU64=AtomicU64::new(0);
static BYTES:AtomicU64=AtomicU64::new(0);
unsafe impl GlobalAlloc for Count {
unsafe fn alloc(&self,l:Layout)->*mut u8 {ALLOCS.fetch_add(1,Relaxed);BYTES.fetch_add(l.size() as u64,Relaxed);unsafe{System.alloc(l)}}
unsafe fn dealloc(&self,p:*mut u8,l:Layout){unsafe{System.dealloc(p,l)}}
unsafe fn realloc(&self,p:*mut u8,l:Layout,n:usize)->*mut u8{ALLOCS.fetch_add(1,Relaxed);BYTES.fetch_add(n as u64,Relaxed);unsafe{System.realloc(p,l,n)}}
}
#[global_allocator] static A:Count=Count;
fn main(){
let args:Vec<_>=std::env::args().collect();
let mode=&args[1]; let path=&args[2]; let n:u64=args[3].parse().unwrap();
let old=key::stamp(&fs::symlink_metadata(path).unwrap());
let new=key::FileKey::of(&fs::symlink_metadata(path).unwrap());
let start=Instant::now(); let a=ALLOCS.load(Relaxed); let b=BYTES.load(Relaxed);
let mut hits=0;
for _ in 0..n{
let m=fs::symlink_metadata(black_box(path)).unwrap();
let hit=if mode=="old"{black_box(key::stamp(&m))==old}else{black_box(key::FileKey::of(&m))==new};
hits+=black_box(hit) as u64;
}
let ns=start.elapsed().as_nanos(); let a=ALLOCS.load(Relaxed)-a;let b=BYTES.load(Relaxed)-b;
println!("mode={mode} n={n} hits={hits} ns={ns} allocations={a} requested_bytes={b} key_inline_sizes={}/{}",std::mem::size_of::<String>(),std::mem::size_of::<key::FileKey>());
assert_eq!(hits,n);
}
