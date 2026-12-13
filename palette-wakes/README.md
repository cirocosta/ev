# Checking a changing session palette

I tested ev `88ce8776954ce8a81ac6807d8b17d50416851073` with its pinned ev-ui `103e204e` and 50,000 synthetic sessions. The original focused test expected 50,000 ranked sessions and saw zero. The repaired fixture checks that the query and results are present before and during sampling. Every changing round must observe directory progress. The All and query cases must also see a new ranked corpus.

[All ten cases](all.tsv) passed 200 timed samples each. [Three more rounds](query.tsv) of `desk.palette_query_50k` passed with 600 timed samples. The load readings of 7.28 and 7.13 exceeded the runner's limit of 6. Timing failures were warnings. Use these runs to check the fixture, not to compare speed.

In the best 200-sample query round, 415 wake deliveries and 199 ranked changes accompanied 200 changes to the directory. Wake callbacks averaged 24.395 allocations per frame outside the frame sample. The frame alone had a median of nine allocations. The two numbers use different statistics. The separate Files cases ranked and built zero session rows. The steady case reported zero frame allocations.

## One worker in a separate recording

[![The ev-ui profiler showing a palette rank worker](rank.png)](rank.png)

I recorded a separate run of the same release executable with macOS `sample` at a requested 1 ms interval and opened it in ev-ui's profiler at `a80d0029`. [Track 25](rank.txt) is one of four palette-rank threads. It includes 1,753 samples, of which 1,338 are waiting on a condition variable. Among the working samples the largest self count belongs to `search::score` at 203. The widths include sleeping threads, so they do not measure CPU utilization. The recording includes setup. Rank threads can change with each round.

To inspect a fresh run, use `sample <pid> 40 1 -file wakes.sample.txt` on the synthetic perf process running `perf desk.palette_query_50k --rounds=3`. Use `profiler load wakes.sample.txt --summary` to locate that run's worker, then select it with `--track`. The raw sample stays local because it includes machine-specific paths.

The [all-case JSON](all.json) and [three-round JSON](query.json) are the original benchmark outputs. Per-case notes come from the lowest-p95 round. Tail counts pool timed samples across rounds.
