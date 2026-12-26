# EV #2259: passive key construction, isolated measurement

Exact prior main d7a6670724414817c54fadfd546719f4a4c904e9 old stamp and landed f8e58f60f1e97a483a6bb8b2ef7f3dea8c43b196 FileKey/of bodies extracted unchanged from lib.rs and catalog/mod.rs into key.rs (only pub visibility adjusted). Both use dev/ino/size-or-len/mtime/mtime_nsec; on Unix MetadataExt::size and Metadata::len both report the file size. The new key stores 40 bytes inline vs String's 24-byte header plus allocated buffer. Both see the same synthetic journal.

Mac ARM64 rustc -C opt-level=3 -C debuginfo=1 --edition 2024 probe.rs -o probe. Run old/new ordered AB/BA (six pairs) with 200000 iterations. Each iteration includes symlink_metadata of scratch file, exact key generation and comparing to cached key; global allocator counts alloc/realloc requested bytes (not live heap). No Manager mutex, HashMap, journal fold or HTTP; not whole-session latency. 200000/200000 hits every run. Median 816.44 to 696.65 ns (-14.67%); old 800000 alloc/realloc calls, 24000000 requested bytes each run, new zero. Instrumentation contributes to old cost; stronger conclusion is removal of formatting/allocation, not an end-to-end improvement promise.

Real EV Profiler 0.1.0 (binary SHA256 33047e1eebd03c106ee6c52a9b12f535a1c539ec4bb3c117fa311f9ec7507183), 3000000 iterations per capture, probe SHA256 83b24639006d44714eab21f7563cf36c8a78261e8efd6fc2bbdd4d4c598629cf.
ev-profiler record profile-old -- ./probe old ./journal 3000000 (repeat for new), summary and top --sort total --limit 20.
Old 2482 samples, stamp inclusive 302ms, lstat own 2110ms; new 2136 samples, lstat own 2090ms. Only one task-owned probe process per export, PIDs 54915/54964, scratch/system paths. No raw trace bundles or actual journal data.
