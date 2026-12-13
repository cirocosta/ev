# Stack profile

`core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) had the largest change in self share, from 34.77% to 0.00% (**-34.77 pp**).

`ev_desk::palette::rank::step` (`late3-ev-view`) accounts for **35.25%** of the current self weight (319000000 of 905000000 ns).
The top 5 leaves account for **82.76%**.

## Selection

- **Before** · `Instruments` · track 20 · `Combined tracks 11,15,19` · `[0..27280999376)` ns · 2744 observations · 0 marks · **2744000000 ns**
- **After** · `Instruments` · track 21 · `Combined tracks 11,15,20` · `[0..23733998418)` ns · 905 observations · 0 marks · **905000000 ns**

Time is statistical sample weight. A system call can include waiting. Check callers before estimating what work you can avoid.
Self weight belongs to the leaf. Inclusive weight counts each symbol once per stack, even in recursion. Shares can overlap across callers.

## Change in self share

Image alias for comparison only · `main3-ev-view` before → `late3-ev-view` after.

Changes use unrounded shares, after minus before in percentage points (pp). Matching uses the exact displayed name and detail. Zero weight means no self cost in that selection. A larger share alone cannot establish longer execution or a change in FPS.

**Ambiguous labels excluded from changes** · 2. The individual tables keep these symbols separate.

### Largest increases

| Function | Before (ns) | After (ns) | Change |
| --- | ---: | ---: | ---: |
| `ev_desk::palette::rank::step` (`late3-ev-view`) | 349000000 (12.72%) | 319000000 (35.25%) | +22.53 pp |
| `<ev_desk::palette::search::Fields>::rank` (`late3-ev-view`) | 0 (0.00%) | 145000000 (16.02%) | +16.02 pp |
| `ev_desk::palette::rank::compute::{closure#5}` (`late3-ev-view`) | 0 (0.00%) | 104000000 (11.49%) | +11.49 pp |
| `ev_desk::palette::search::score` (`late3-ev-view`) | 79000000 (2.88%) | 108000000 (11.93%) | +9.05 pp |
| `<deduplicated_symbol>` (`late3-ev-view`) | 55000000 (2.00%) | 69000000 (7.62%) | +5.62 pp |

### Largest decreases

| Function | Before (ns) | After (ns) | Change |
| --- | ---: | ---: | ---: |
| `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 954000000 (34.77%) | 0 (0.00%) | -34.77 pp |
| `ev_desk::palette::rank::compute::{closure#4}` (`main3-ev-view`) | 521000000 (18.99%) | 0 (0.00%) | -18.99 pp |
| `core::slice::sort::shared::smallsort::insert_tail::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 176000000 (6.41%) | 0 (0.00%) | -6.41 pp |
| `core::slice::sort::shared::smallsort::small_sort_general::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 98000000 (3.57%) | 0 (0.00%) | -3.57 pp |
| `<core::str::pattern::StrSearcher as core::str::pattern::Searcher>::next_match` (`main3-ev-view`) | 79000000 (2.88%) | 0 (0.00%) | -2.88 pp |

## After

| # | Function | Self (ns) | Self share | Inclusive (ns) | Inclusive share |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | `ev_desk::palette::rank::step` (`late3-ev-view`) | 319000000 | 35.25% | 897000000 | 99.12% |
| 2 | `<ev_desk::palette::search::Fields>::rank` (`late3-ev-view`) | 145000000 | 16.02% | 304000000 | 33.59% |
| 3 | `ev_desk::palette::search::score` (`late3-ev-view`) | 108000000 | 11.93% | 174000000 | 19.23% |
| 4 | `ev_desk::palette::rank::compute::{closure#5}` (`late3-ev-view`) | 104000000 | 11.49% | 416000000 | 45.97% |
| 5 | `_platform_memcmp` (`libsystem_platform.dylib`) | 73000000 | 8.07% | 73000000 | 8.07% |
| 6 | `<deduplicated_symbol>` (`late3-ev-view`) | 69000000 | 7.62% | 69000000 | 7.62% |
| 7 | `DYLD-STUB$$memcmp` (`late3-ev-view`) | 22000000 | 2.43% | 22000000 | 2.43% |
| 8 | `_platform_memmove` (`libsystem_platform.dylib`) | 20000000 | 2.21% | 20000000 | 2.21% |
| 9 | `ev_desk::palette::search::boundary` (`late3-ev-view`) | 13000000 | 1.44% | 13000000 | 1.44% |
| 10 | `_xzm_malloc_tc` (`libsystem_malloc.dylib`) | 4000000 | 0.44% | 4000000 | 0.44% |

### Heaviest paths to the top leaves

1. **319000000 of 319000000 ns** · (2 earlier calls) → `<std::sys::thread::unix::Thread>::new::thread_start` → `<std::thread::lifecycle::spawn_unchecked<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step`
2. **131000000 of 145000000 ns** · (4 earlier calls) → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step` → `ev_desk::palette::rank::compute::{closure#5}` → `<ev_desk::palette::search::Fields>::rank`
3. **92000000 of 108000000 ns** · (5 earlier calls) → `ev_desk::palette::rank::step` → `ev_desk::palette::rank::compute::{closure#5}` → `<ev_desk::palette::search::Fields>::rank` → `ev_desk::palette::search::score`
4. **98000000 of 104000000 ns** · (3 earlier calls) → `<std::thread::lifecycle::spawn_unchecked<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step` → `ev_desk::palette::rank::compute::{closure#5}`
5. **49000000 of 73000000 ns** · (6 earlier calls) → `ev_desk::palette::rank::compute::{closure#5}` → `<ev_desk::palette::search::Fields>::rank` → `ev_desk::palette::search::score` → `_platform_memcmp`

Import note · `Time Profiler assigns a statistical weight to each point sample.`

Import note · `Samples without a backtrace appear as [no stack] (23).`

[![After in the stack inspector](profile.png)](profile.png)

## Before

| # | Function | Self (ns) | Self share | Inclusive (ns) | Inclusive share |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 954000000 | 34.77% | 1305000000 | 47.56% |
| 2 | `ev_desk::palette::rank::compute::{closure#4}` (`main3-ev-view`) | 521000000 | 18.99% | 880000000 | 32.07% |
| 3 | `ev_desk::palette::rank::step` (`main3-ev-view`) | 349000000 | 12.72% | 2733000000 | 99.60% |
| 4 | `core::slice::sort::shared::smallsort::insert_tail::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 176000000 | 6.41% | 176000000 | 6.41% |
| 5 | `core::slice::sort::shared::smallsort::small_sort_general::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` (`main3-ev-view`) | 98000000 | 3.57% | 321000000 | 11.70% |
| 6 | `_platform_memcmp` (`libsystem_platform.dylib`) | 93000000 | 3.39% | 93000000 | 3.39% |
| 7 | `ev_desk::palette::search::score` (`main3-ev-view`) | 79000000 | 2.88% | 280000000 | 10.20% |
| 8 | `<core::str::pattern::StrSearcher as core::str::pattern::Searcher>::next_match` (`main3-ev-view`) | 79000000 | 2.88% | 79000000 | 2.88% |
| 9 | `ev_desk::palette::search::rank` (`main3-ev-view`) | 59000000 | 2.15% | 333000000 | 12.14% |
| 10 | `<deduplicated_symbol>` (`main3-ev-view`) | 55000000 | 2.00% | 55000000 | 2.00% |

### Heaviest paths to the top leaves

1. **231000000 of 954000000 ns** · (3 earlier calls) → `<std::thread::lifecycle::spawn_unchecked<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step` → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>`
2. **513000000 of 521000000 ns** · (3 earlier calls) → `<std::thread::lifecycle::spawn_unchecked<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step` → `ev_desk::palette::rank::compute::{closure#4}`
3. **349000000 of 349000000 ns** · (2 earlier calls) → `<std::sys::thread::unix::Thread>::new::thread_start` → `<std::thread::lifecycle::spawn_unchecked<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}` → `std::sys::backtrace::__rust_begin_short_backtrace::<<ev_desk::palette::rank::Ranker>::start::{closure#0}, ()>` → `ev_desk::palette::rank::step`
4. **38000000 of 176000000 ns** · (9 earlier calls) → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::shared::smallsort::small_sort_general::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::shared::smallsort::insert_tail::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>`
5. **19000000 of 98000000 ns** · (9 earlier calls) → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::unstable::quicksort::quicksort::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>` → `core::slice::sort::shared::smallsort::small_sort_general::<(ev_desk::palette::search::Rank, (u8, usize, bool, u32)), <[(ev_desk::palette::search::Rank, (u8, usize, bool, u32))]>::sort_unstable_by<ev_desk::palette::rank::compute::{closure#5}>::{closure#0}>`

Import note · `Time Profiler assigns a statistical weight to each point sample.`

Import note · `Samples without a backtrace appear as [no stack] (23).`

[![Before in the stack inspector](before.png)](before.png)

Review labels, notes and screenshots for sensitive information before sharing.
