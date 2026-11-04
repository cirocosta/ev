#!/bin/bash
# run only in a disposable Linux guest; never formats existing devices.
set -euo pipefail

readonly MIN_FREE_KIB=$((3 * 1024 * 1024))
loops=()
mounts=()

die() {
    echo "$1" >&2
    exit 1
}

check_guest() {
    local lab=$1 tool
    [[ $(uname -s) == Linux ]] || die 'requires a disposable Linux guest'
    [[ "$lab" = /* && ! -e "$lab" ]] || die 'lab must be an absent absolute directory'
    for tool in python3 mkfs.ext4 mkfs.xfs mkfs.btrfs btrfs losetup mount mountpoint; do
        command -v "$tool" >/dev/null
    done
}

check_free_space() {
    local free_kib
    free_kib=$(df -Pk "$1" | awk 'NR == 2 { print $4 }')
    ((free_kib >= MIN_FREE_KIB)) || die 'requires at least 3 GiB free'
}

# keep going so one failed unmount cannot leave the loop devices attached.
cleanup() {
    local rc=$? i loop
    for ((i = ${#mounts[@]} - 1; i >= 0; i--)); do
        sudo umount "${mounts[i]}" || rc=1
    done
    for loop in "${loops[@]}"; do sudo losetup -d "$loop" || rc=1; done
    exit "$rc"
}

# mount_fixture LAB FS: format a new sparse image, never an existing device.
mount_fixture() {
    local lab=$1 fs=$2 loop
    truncate -s 768M "$lab/$fs.img"
    mkdir "$lab/$fs"
    loop=$(sudo losetup --find --show "$lab/$fs.img")
    loops+=("$loop")
    case "$fs" in
    ext4) sudo mkfs.ext4 -q "$loop" ;;
    xfs) sudo mkfs.xfs -q -m reflink=1 "$loop" ;;
    btrfs) sudo mkfs.btrfs -q "$loop" ;;
    esac
    sudo mount "$loop" "$lab/$fs"
    mounts+=("$lab/$fs")
}

main() {
    local lab=${1:?usage: volume-linux-lab.sh NEW_ABSOLUTE_DIRECTORY} fs
    check_guest "$lab"
    mkdir -p "$lab"
    check_free_space "$lab"
    cp "$(dirname "$0")/volume-linux-lab.py" "$lab/run.py"
    trap cleanup EXIT
    uname -a
    python3 --version
    for fs in ext4 xfs btrfs; do
        mount_fixture "$lab" "$fs"
    done
    sudo python3 "$lab/run.py" "$lab"
}

main "$@"
