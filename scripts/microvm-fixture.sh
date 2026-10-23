#!/bin/sh
# prepare a synthetic guest without mounting images or changing the host.
set -eu

if [ "$#" -ne 2 ]; then
    echo "usage: $0 VERIFIED_ASSET_DIRECTORY NEW_FIXTURE_DIRECTORY" >&2
    exit 2
fi
assets=$(readlink -f "$1")
printf '%s  %s\n' \
    c5ca053cfe1d85c5b96dff8b9bc57045f7f184a30ffb6b65776409ca90388677 \
    "$assets/alpine.tar.gz" | sha256sum -c -
mkdir "$2"
output=$(readlink -f "$2")
mkdir "$output/root"
tar --no-same-owner -xzf "$assets/alpine.tar.gz" -C "$output/root"
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build \
    -o "$output/root/vsock-echo" ./internal/microvm/testdata/vsock-echo
cat > "$output/root/init" <<'GUEST'
#!/bin/sh
set -eu
mount -t proc proc /proc
mount -t sysfs sysfs /sys
if ! mountpoint -q /dev; then mount -t devtmpfs devtmpfs /dev; fi
/vsock-echo &
mkdir -p /data
mount /dev/vdb /data
count=0
if [ -f /data/boots ]; then count=$(cat /data/boots); fi
count=$((count + 1))
printf '%s\n' "$count" > /data/boots
sync
echo "EV_MICROVM_READY $count"
writes=0
while :; do
    writes=$((writes + 1))
    printf '%s\n' "$writes" > /data/heartbeat
    sync
    echo "EV_MICROVM_WRITE $writes"
    /bin/sleep 0.01
done
GUEST
chmod 755 "$output/root/init"
truncate -s 128M "$output/rootfs.ext4"
mkfs.ext4 -q -F -O '^metadata_csum_seed,^orphan_file' -d "$output/root" "$output/rootfs.ext4"
echo "synthetic worker root: $output/rootfs.ext4"
