# Stack profile

`<ev_desk::palette::Palette>::take` (`main3-ev-view`) had the largest change in self share, from 11.81% to 0.00% (**-11.81 pp**).

`swtch_pri` (`libsystem_kernel.dylib`) accounts for **48.98%** of the current self weight (863000000 of 1762000000 ns).
The top 5 leaves account for **58.34%**.

## Selection

- **Before** · `Instruments` · track 1 · `Main Thread (0x886a5ac) (main3-ev-view, pid: 29621)` · `[0..27280999376)` ns · 5226 observations · 0 marks · **5226000000 ns**
- **After** · `Instruments` · track 1 · `Main Thread (0x886b639) (late3-ev-view, pid: 30328)` · `[0..23733998418)` ns · 1762 observations · 0 marks · **1762000000 ns**

Time is statistical sample weight. A system call can include waiting. Check callers before estimating what work you can avoid.
Self weight belongs to the leaf. Inclusive weight counts each symbol once per stack, even in recursion. Shares can overlap across callers.

## Change in self share

Image alias for comparison only · `main3-ev-view` before → `late3-ev-view` after.

Changes use unrounded shares, after minus before in percentage points (pp). Matching uses the exact displayed name and detail. Zero weight means no self cost in that selection. A larger share alone cannot establish longer execution or a change in FPS.

**Ambiguous labels excluded from changes** · 1. The individual tables keep these symbols separate.

### Largest increases

| Function | Before (ns) | After (ns) | Change |
| --- | ---: | ---: | ---: |
| `<ev_desk::sidebar::model::SidebarList as ev_ui::surface::RowList>::get` (`late3-ev-view`) | 12000000 (0.23%) | 33000000 (1.87%) | +1.64 pp |
| `OTL::Coverage::SearchFmt1Binary(unsigned short) const` (`CoreText`) | 6000000 (0.11%) | 13000000 (0.74%) | +0.62 pp |
| `TRunGlue::GetGlyphID(long) const` (`CoreText`) | 11000000 (0.21%) | 14000000 (0.79%) | +0.58 pp |
| `OTL::GDEF::DeltaValue(void const*, void const*, unsigned short, std::__1::span<short const, 18446744073709551615ul>) const` (`CoreText`) | 1000000 (0.02%) | 10000000 (0.57%) | +0.55 pp |
| `<ev_ui::surface::state::Surface<ev_desk::sidebar::model::SidebarList, ev_desk::sidebar::paint::SidebarPrepare>>::set_rows` (`late3-ev-view`) | 4000000 (0.08%) | 10000000 (0.57%) | +0.49 pp |

### Largest decreases

| Function | Before (ns) | After (ns) | Change |
| --- | ---: | ---: | ---: |
| `<ev_desk::palette::Palette>::take` (`main3-ev-view`) | 617000000 (11.81%) | 0 (0.00%) | -11.81 pp |
| `<ev_desk::palette::Target as core::cmp::PartialEq>::eq` (`main3-ev-view`) | 469000000 (8.97%) | 0 (0.00%) | -8.97 pp |
| `<ev_ui::surface::pool::Pool>::run_pending` (`late3-ev-view`) | 341000000 (6.53%) | 70000000 (3.97%) | -2.55 pp |
| `mach_absolute_time` (`libsystem_kernel.dylib`) | 246000000 (4.71%) | 46000000 (2.61%) | -2.10 pp |
| `swtch_pri` (`libsystem_kernel.dylib`) | 2602000000 (49.79%) | 863000000 (48.98%) | -0.81 pp |

## After

| # | Function | Self (ns) | Self share | Inclusive (ns) | Inclusive share |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | `swtch_pri` (`libsystem_kernel.dylib`) | 863000000 | 48.98% | 863000000 | 48.98% |
| 2 | `<ev_ui::surface::pool::Pool>::run_pending` (`late3-ev-view`) | 70000000 | 3.97% | 102000000 | 5.79% |
| 3 | `mach_absolute_time` (`libsystem_kernel.dylib`) | 46000000 | 2.61% | 46000000 | 2.61% |
| 4 | `<ev_desk::sidebar::model::SidebarList as ev_ui::surface::RowList>::get` (`late3-ev-view`) | 33000000 | 1.87% | 36000000 | 2.04% |
| 5 | `TRunGlue::FocusOnIndex(long) const` (`CoreText`) | 16000000 | 0.91% | 17000000 | 0.96% |
| 6 | `OTL::Coverage::SearchFmt2Binary(unsigned short) const` (`CoreText`) | 16000000 | 0.91% | 16000000 | 0.91% |
| 7 | `TRunGlue::GetGlyphID(long) const` (`CoreText`) | 14000000 | 0.79% | 22000000 | 1.25% |
| 8 | `OTL::Coverage::SearchFmt1Binary(unsigned short) const` (`CoreText`) | 13000000 | 0.74% | 13000000 | 0.74% |
| 9 | `<ev_host::script::Script<ev_ui::driver::Driver<ev_desk::app::Desk, ev_ui::mac::MetalPresenter>>>::frame` (`late3-ev-view`) | 12000000 | 0.68% | 621000000 | 35.24% |
| 10 | `_xzm_free_tc` (`libsystem_malloc.dylib`) | 12000000 | 0.68% | 12000000 | 0.68% |

### Heaviest paths to the top leaves

1. **656000000 of 863000000 ns** · (11 earlier calls) → `ev_desk::perf::palette_keystroke` → `ev_desk::perf::wait_for_palette` → `cthread_yield` → `swtch_pri`
2. **48000000 of 70000000 ns** · (11 earlier calls) → `ev_desk::perf::palette_keystroke` → `ev_desk::perf::wait_for_palette` → `<ev_desk::perf::World<ev_ui::mac::MetalPresenter> as ev_desk::perf::Bench>::frame` → `<ev_ui::surface::pool::Pool>::run_pending`
3. **33000000 of 46000000 ns** · (14 earlier calls) → `<std::sys::pal::unix::time::Timespec>::now` → `clock_gettime` → `clock_gettime_nsec_np` → `mach_absolute_time`
4. **27000000 of 33000000 ns** · (19 earlier calls) → `<ev_desk::app::Desk>::sync` → `<ev_desk::sidebar::Sidebar>::apply` → `<ev_ui::surface::state::Surface<ev_desk::sidebar::model::SidebarList, ev_desk::sidebar::paint::SidebarPrepare>>::set_rows` → `<ev_desk::sidebar::model::SidebarList as ev_ui::surface::RowList>::get`
5. **2000000 of 16000000 ns** · (36 earlier calls) → `OTL::GPOS::ApplyPairPos(OTL::LookupSubtable const*, TGlyphIterator&, unsigned int) const` → `TGlyphIterator::Next(long)` → `TGlyphIterator::CurrentGlyphIsIgnored(OTL::Lookup const*) const` → `TRunGlue::FocusOnIndex(long) const`

Import note · `Time Profiler assigns a statistical weight to each point sample.`

Import note · `Samples without a backtrace appear as [no stack] (23).`

[![After in the stack inspector](profile.png)](profile.png)

## Before

| # | Function | Self (ns) | Self share | Inclusive (ns) | Inclusive share |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | `swtch_pri` (`libsystem_kernel.dylib`) | 2602000000 | 49.79% | 2602000000 | 49.79% |
| 2 | `<ev_desk::palette::Palette>::take` (`main3-ev-view`) | 617000000 | 11.81% | 1115000000 | 21.34% |
| 3 | `<ev_desk::palette::Target as core::cmp::PartialEq>::eq` (`main3-ev-view`) | 469000000 | 8.97% | 508000000 | 9.72% |
| 4 | `<ev_ui::surface::pool::Pool>::run_pending` (`main3-ev-view`) | 341000000 | 6.53% | 452000000 | 8.65% |
| 5 | `mach_absolute_time` (`libsystem_kernel.dylib`) | 246000000 | 4.71% | 246000000 | 4.71% |
| 6 | `pthread_mutex_unlock` (`libsystem_pthread.dylib`) | 45000000 | 0.86% | 45000000 | 0.86% |
| 7 | `<ev_host::script::Script<ev_ui::driver::Driver<ev_desk::app::Desk, ev_ui::mac::MetalPresenter>>>::frame` (`main3-ev-view`) | 35000000 | 0.67% | 573000000 | 10.96% |
| 8 | `_platform_memcmp` (`libsystem_platform.dylib`) | 35000000 | 0.67% | 35000000 | 0.67% |
| 9 | `pthread_mutex_lock` (`libsystem_pthread.dylib`) | 31000000 | 0.59% | 31000000 | 0.59% |
| 10 | `OTL::Coverage::SearchFmt2Binary(unsigned short) const` (`CoreText`) | 23000000 | 0.44% | 23000000 | 0.44% |

### Heaviest paths to the top leaves

1. **1655000000 of 2602000000 ns** · (12 earlier calls) → `<ev_gauge::runner::Run>::sample::<(), ev_desk::perf::palette_keystroke::{closure#0}::{closure#0}>` → `ev_desk::perf::wait_for_palette` → `cthread_yield` → `swtch_pri`
2. **406000000 of 617000000 ns** · (15 earlier calls) → `<ev_desk::app::Desk as ev_ui::driver::App>::host_wake` → `<ev_desk::app::Desk as ev_ui::driver::App>::wake` → `<ev_desk::palette::Palette>::follow` → `<ev_desk::palette::Palette>::take`
3. **292000000 of 469000000 ns** · (16 earlier calls) → `<ev_desk::app::Desk as ev_ui::driver::App>::wake` → `<ev_desk::palette::Palette>::follow` → `<ev_desk::palette::Palette>::take` → `<ev_desk::palette::Target as core::cmp::PartialEq>::eq`
4. **199000000 of 341000000 ns** · (12 earlier calls) → `<ev_gauge::runner::Run>::sample::<(), ev_desk::perf::palette_keystroke::{closure#0}::{closure#0}>` → `ev_desk::perf::wait_for_palette` → `<ev_desk::perf::World<ev_ui::mac::MetalPresenter> as ev_desk::perf::Bench>::frame` → `<ev_ui::surface::pool::Pool>::run_pending`
5. **149000000 of 246000000 ns** · (15 earlier calls) → `<std::sys::pal::unix::time::Timespec>::now` → `clock_gettime` → `clock_gettime_nsec_np` → `mach_absolute_time`

Import note · `Time Profiler assigns a statistical weight to each point sample.`

Import note · `Samples without a backtrace appear as [no stack] (23).`

[![Before in the stack inspector](before.png)](before.png)

Review labels, notes and screenshots for sensitive information before sharing.
