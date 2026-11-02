#!/bin/bash
# run only in a disposable Linux guest; never formats existing devices.
set -euo pipefail
[[ $(uname -s) == Linux ]] || {
    echo 'requires a disposable Linux guest' >&2
    exit 1
}
lab=${1:?usage: volume-linux-lab.sh NEW_ABSOLUTE_DIRECTORY}
[[ "$lab" = /* && ! -e "$lab" ]] || {
    echo 'lab must be an absent absolute directory' >&2
    exit 1
}
for tool in python3 mkfs.ext4 mkfs.xfs mkfs.btrfs btrfs losetup mount mountpoint; do
    command -v "$tool" >/dev/null
done
mkdir -p "$lab"
free_kib=$(df -Pk "$lab" | awk 'NR == 2 { print $4 }')
((free_kib >= 3 * 1024 * 1024)) || {
    echo 'requires at least 3 GiB free' >&2
    exit 1
}
cp "$(dirname "$0")/volume-linux-lab.py" "$lab/run.py"
loops=()
mounts=()
cleanup() {
    rc=$?
    for ((i = ${#mounts[@]} - 1; i >= 0; i--)); do
        sudo umount "${mounts[i]}" || rc=1
    done
    for loop in "${loops[@]}"; do sudo losetup -d "$loop" || rc=1; done
    exit "$rc"
}
trap cleanup EXIT
uname -a
python3 --version
for fs in ext4 xfs btrfs; do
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
done
sudo python3 "$lab/run.py" "$lab"
