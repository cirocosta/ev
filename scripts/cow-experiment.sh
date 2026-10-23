#!/bin/sh
# run only inside a disposable Linux worker with a local containerd daemon.
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: $0 PROJECT_TEST_BINARY NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
if [ "$(id -u)" -ne 0 ]; then
    echo "run as root inside a disposable Linux worker" >&2
    exit 2
fi
binary=$(readlink -f "$1")
test -x "$binary"
mkdir "$2"
output=$(readlink -f "$2")
mkdir "$output/work"
"$binary" -test.list '^TestCOW' > "$output/tests.txt"
for name in TestCOWPrivateGitAndDirtyResume TestCOWLeaseHandoffAndDeletion TestCOWMeasurements TestCOWRuntimeRootLifetime \
    TestCOWInterruptedLifecycle TestCOWMissingReadyStorage TestCOWParallelRetention \
    TestCOWHighEntryParallelRetention \
    TestCOWLargeCopyUpAndFileAPIs TestCOWOwnedDaemonRestart; do
    if ! grep -Fxq "$name" "$output/tests.txt"; then
        echo "missing $name: build the test binary with -tags cowexperiment" >&2
        exit 2
    fi
done
if [ "$(findmnt -n -o FSTYPE -T "$output/work")" != ext4 ]; then
    echo "the initial experiment requires ext4 for its workspace baseline" >&2
    exit 2
fi
{
    date -u
    uname -a
    cat /etc/os-release
    lscpu
    free -b
    containerd --version
    runc --version
    ctr --address "${EV_COW_ADDRESS:-/run/containerd/containerd.sock}" version
    git --version
    findmnt -T "$output/work"
    df -B1 "$output/work"
    df -i "$output/work"
    sha256sum "$binary"
} > "$output/environment.txt"
if TMPDIR="$output/work" EV_COW_EXPERIMENT=1 "$binary" \
    -test.run '^TestCOW' -test.v -test.count=1 -test.timeout=10m > "$output/raw.log" 2>&1; then
    df -B1 "$output/work" > "$output/space-after.txt"
    df -i "$output/work" >> "$output/space-after.txt"
    echo "experiment passed; evidence in $output"
else
    cat "$output/raw.log" >&2
    echo "experiment failed; retain $output and inspect its namespaces and mounts" >&2
    exit 1
fi
