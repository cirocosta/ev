#!/bin/bash
set -euo pipefail
w=/tmp/ev2184-ios.zrLoFo
for mode in ordinary mixed; do
 for count in 30000 300000; do
  for order in 'base candidate' 'candidate base' 'base candidate' 'candidate base'; do
   for kind in $order; do
    printf '%s %s %s\n' "$kind" "$mode" "$count"
    "$w/perf-$kind-probe/.build/release/ReplayProbe" "$count" 11 "$mode"
   done
  done
 done
done
