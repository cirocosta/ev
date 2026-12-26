use ev_store::volume::export_dir;
use std::{collections::BTreeSet, hint::black_box, io, path::PathBuf, time::Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let fixture = PathBuf::from(args.next().unwrap());
    let count: usize = args.next().unwrap().parse().unwrap();
    let output = args.next();
    let skip = BTreeSet::from([PathBuf::from("ignored")]);
    let started = Instant::now();
    if let Some(output) = output {
        assert_eq!(count, 1);
        let mut archive = Vec::new();
        export_dir(&fixture, &skip, &mut archive).unwrap();
        std::fs::write(output, &archive).unwrap();
        println!("archive {} bytes", archive.len());
    } else {
        for _ in 0..count {
            export_dir(black_box(&fixture), black_box(&skip), io::sink()).unwrap();
        }
    }
    println!("{count} {}", started.elapsed().as_nanos());
}
