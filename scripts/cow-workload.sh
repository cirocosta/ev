#!/bin/sh
# run only inside the explicitly provisioned disposable Linux worker.
set -eu

if [ "$#" -ne 5 ]; then
    echo "usage: $0 TEST_BINARY SOURCE_ARCHIVE GO_BINARY SOURCE_COMMIT NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
if [ "$(id -u)" -ne 0 ]; then
    echo "run as root in the disposable Linux worker" >&2
    exit 2
fi
binary=$(readlink -f "$1")
archive=$(readlink -f "$2")
go_binary=$(readlink -f "$3")
source_commit=$4
case "$source_commit" in
    *[!0-9a-f]*|'') echo "source commit must be a lowercase SHA-1" >&2; exit 2 ;;
esac
if [ "${#source_commit}" -ne 40 ]; then
    echo "source commit must contain 40 hexadecimal characters" >&2
    exit 2
fi
test -x "$binary"
test -x "$go_binary"
test -f "$archive"
mkdir "$5"
output=$(readlink -f "$5")
mkdir "$output/work"
if [ "$(findmnt -n -o FSTYPE -T "$output/work")" != ext4 ]; then
    echo "the workload requires ext4 for its source and private directory baseline" >&2
    exit 2
fi
"$binary" -test.list '^TestCOW' > "$output/tests.txt"
case "${EV_COW_WORKLOAD_MODE:-warm}" in
    warm) names='TestCOWPinnedEVBuild TestCOWHighEntryParallelRetention'; pattern='^TestCOW(HighEntryParallelRetention|PinnedEVBuild)$' ;;
    incremental) names='TestCOWPinnedEVIncrementalBuild'; pattern='^TestCOWPinnedEVIncrementalBuild$' ;;
    *) echo "EV_COW_WORKLOAD_MODE must be warm or incremental" >&2; exit 2 ;;
esac
for name in $names; do
    if ! grep -Fxq "$name" "$output/tests.txt"; then
        echo "missing $name: build with -tags cowexperiment" >&2
        exit 2
    fi
done
{
    date -u
    uname -a
    lscpu
    free -b
    "$go_binary" version
    containerd --version
    ctr --address "${EV_COW_ADDRESS:-/run/containerd/containerd.sock}" version
    git --version
    findmnt -T "$output/work"
    sha256sum "$binary" "$archive" "$go_binary"
    echo "operator_source_commit=$source_commit"
    echo "samples=${EV_COW_SAMPLES:-20}"
    echo "mode=${EV_COW_WORKLOAD_MODE:-warm}"
} > "$output/environment.txt"
if TMPDIR="$output/work" EV_COW_EXPERIMENT=1 EV_COW_SAMPLES="${EV_COW_SAMPLES:-20}" \
    EV_COW_SOURCE_ARCHIVE="$archive" EV_COW_SOURCE_COMMIT="$source_commit" EV_COW_GO="$go_binary" \
    "$binary" -test.run "$pattern" \
    -test.v -test.count=1 -test.timeout=20m > "$output/raw.log" 2>&1; then
    df -B1 "$output/work" > "$output/space-after.txt"
    df -i "$output/work" >> "$output/space-after.txt"
    echo "workload passed; evidence in $output"
else
    cat "$output/raw.log" >&2
    echo "workload failed; retain $output and inspect experiment namespaces and mounts" >&2
    exit 1
fi
