"""Sample transfer methods on loopback filesystems that volume-linux-lab.sh mounts.

Emits JSON lines on stdout. Standard library only: the lab copies this file alone
into a disposable guest.
"""

import argparse
import concurrent.futures
import ctypes
import errno
import fcntl
import hashlib
import json
import os
import shutil
import subprocess
import time
from pathlib import Path

FICLONE = 0x40049409
CHUNK = 1048576
FILESYSTEMS = ["ext4", "xfs", "btrfs"]
WORKLOADS = [
    ("small", [4096] * 512),
    ("mixed", [4096] * 256 + [CHUNK] * 16),
    ("large", [8 * CHUNK] * 4),
]
FIXED_TIME_NS = 1700000000123456789

libc = ctypes.CDLL(None, use_errno=True)


class UnsupportedCloneError(OSError):
    pass


def sync(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY)
    result = libc.syncfs(fd)
    os.close(fd)
    if result:
        raise OSError(ctypes.get_errno(), "syncfs")


def emit(**fields) -> None:
    print(json.dumps(fields), flush=True)


def cmd(*args: str) -> str:
    return subprocess.check_output(args, text=True).strip()


def subvolume(*args: object, quiet: bool = True) -> None:
    subprocess.run(
        ["btrfs", "subvolume", *map(str, args)],
        check=True,
        stdout=subprocess.DEVNULL if quiet else None,
    )


def manifest(path: Path) -> dict:
    return {
        str(file.relative_to(path)): (
            hashlib.sha256(file.read_bytes()).hexdigest(),
            file.stat().st_mode & 0o777,
            file.stat().st_mtime_ns,
        )
        for file in path.rglob("*")
        if file.is_file()
    }


def transfer(source: Path, destination: Path, method: str) -> None:
    with open(source, "rb") as src, open(destination, "wb") as dst:
        if method == "clone":
            try:
                fcntl.ioctl(dst, FICLONE, src.fileno())
            except OSError as error:
                if error.errno == errno.EOPNOTSUPP:
                    raise UnsupportedCloneError(error.errno, str(error)) from error
                raise
        elif method == "cfr":
            while os.copy_file_range(src.fileno(), dst.fileno(), CHUNK):
                pass
        else:
            while data := src.read(CHUNK):
                dst.write(data)
        dst.flush()
        os.fsync(dst.fileno())
    shutil.copystat(source, destination)
    with open(destination, "rb") as dst:
        os.fsync(dst.fileno())


def check_lab_mount(root: Path, fs: str) -> Path:
    """Refuse anything but the empty filesystem on the lab's own loopback image."""
    if fs not in FILESYSTEMS:
        raise ValueError("expected ext4, xfs or btrfs")
    mount = root / fs
    if not os.path.ismount(mount) or any(
        entry.name != "lost+found" for entry in mount.iterdir()
    ):
        raise ValueError("requires an empty, mounted disposable filesystem")
    device = cmd("findmnt", "-no", "SOURCE", "--target", str(mount)).split("[")[0]
    backing = Path(
        cmd("losetup", "--noheadings", "--output", "BACK-FILE", device)
    ).resolve()
    if backing != (root / f"{fs}.img").resolve():
        raise ValueError("mount must use the lab's own loopback image")
    if cmd("findmnt", "-no", "FSTYPE", "--target", str(mount)) != fs:
        raise ValueError("unexpected filesystem type")
    return mount


def create_source(mount: Path, fs: str, sizes: list) -> tuple:
    """Write random files with fixed metadata and return them with their manifest."""
    source = mount / "source"
    source.mkdir()
    for index, size in enumerate(sizes):
        file = source / str(index)
        file.write_bytes(os.urandom(size))
        file.chmod(0o640)
        os.utime(file, ns=(FIXED_TIME_NS, FIXED_TIME_NS))
    sync(source)
    expected = manifest(source)
    if fs == "btrfs":
        # snapshots need the source to be a subvolume.
        subvol = mount / "sub"
        subvolume("create", subvol)
        for file in source.iterdir():
            shutil.move(str(file), str(subvol / file.name))
        source.rmdir()
        subvol.rename(source)
        sync(source)
    return source, expected


def copy_tree(source: Path, destination: Path, method: str, workers: int) -> None:
    destination.mkdir()
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        list(
            pool.map(
                lambda file: transfer(file, destination / file.name, method),
                source.iterdir(),
            )
        )


def check_independence(mount: Path, fs: str, source: Path, destination: Path) -> None:
    """Writing to the destination must not reach the base or a second private copy."""
    sibling = mount / "sibling"
    sibling.mkdir()
    file = next(source.iterdir())
    transfer(file, sibling / file.name, "clone" if fs != "ext4" else "rw")
    original = file.read_bytes()
    with open(destination / file.name, "r+b") as out:
        out.write(b"private")
        out.flush()
        os.fsync(out.fileno())
    assert (
        file.read_bytes() == original and (sibling / file.name).read_bytes() == original
    )
    shutil.rmtree(sibling)


def sample(
    mount: Path,
    fs: str,
    source: Path,
    expected: dict,
    method: str,
    workers: int,
) -> dict:
    """Time one transfer, verify it, and always remove the destination."""
    destination = mount / "destination"
    start = time.perf_counter()
    try:
        if method == "snapshot":
            subvolume("snapshot", source, destination)
        else:
            copy_tree(source, destination, method, workers)
        before_sync = time.perf_counter()
        sync(destination)
        end = time.perf_counter()
        assert manifest(destination) == expected
        check_independence(mount, fs, source, destination)
        return {
            "operation_s": before_sync - start,
            "syncfs_s": end - before_sync,
            "total_s": end - start,
        }
    finally:
        if destination.exists():
            if method == "snapshot":
                subvolume("delete", destination)
            else:
                shutil.rmtree(destination)
        sync(mount)


def sample_methods(
    mount: Path, fs: str, workload: str, sizes: list, source: Path, expected: dict
) -> None:
    methods = ["rw", "cfr", "clone"] + (["snapshot"] if fs == "btrfs" else [])
    for repeat in range(3):
        offset = repeat % len(methods)
        for method in methods[offset:] + methods[:offset]:
            for workers in [1] if method == "snapshot" else [1, 2, 4]:
                try:
                    timings = sample(mount, fs, source, expected, method, workers)
                except UnsupportedCloneError as error:
                    if method != "clone" or fs != "ext4":
                        raise
                    emit(event="unsupported", fs=fs, method=method, errno=error.errno)
                    continue
                emit(
                    event="sample",
                    fs=fs,
                    workload=workload,
                    method=method,
                    workers=workers,
                    repeat=repeat,
                    files=len(sizes),
                    bytes=sum(sizes),
                    **timings,
                    verified=True,
                )


def check_source_deletion(
    mount: Path, fs: str, workload: str, source: Path, expected: dict
) -> None:
    """Deleting the source must not invalidate a surviving tree."""
    survivor = mount / "survivor"
    if fs == "btrfs":
        subvolume("snapshot", source, survivor)
        subvolume("delete", source)
    else:
        survivor.mkdir()
        for file in source.iterdir():
            transfer(file, survivor / file.name, "clone" if fs == "xfs" else "rw")
        shutil.rmtree(source)
    sync(mount)
    assert manifest(survivor) == expected
    if fs == "btrfs":
        subvolume("delete", survivor)
    else:
        shutil.rmtree(survivor)
    sync(mount)
    emit(event="source_deletion", fs=fs, workload=workload, verified=True)


def check_nested_and_reclaim(mount: Path) -> None:
    """Snapshots exclude nested subvolumes; time deletion and reclaim separately."""
    base = mount / "base"
    nested = base / "nested"
    snap = mount / "snap"
    subvolume("create", base, quiet=False)
    subvolume("create", nested, quiet=False)
    (nested / "excluded").write_text("nested")
    subvolume("snapshot", base, snap, quiet=False)
    assert not (snap / "nested" / "excluded").exists()
    usage_before = cmd("btrfs", "filesystem", "usage", "-b", str(mount))
    start = time.perf_counter()
    for subvol in [snap, nested, base]:
        subvolume("delete", subvol, quiet=False)
    deletion = time.perf_counter() - start
    start = time.perf_counter()
    subvolume("sync", mount, quiet=False)
    sync(mount)
    emit(
        event="nested_and_reclaim",
        excluded=True,
        delete_s=deletion,
        reclaim_wait_s=time.perf_counter() - start,
        usage_before=usage_before,
        usage_after=cmd("btrfs", "filesystem", "usage", "-b", str(mount)),
    )


def run(root: Path, fs: str) -> None:
    mount = check_lab_mount(root, fs)
    emit(
        event="environment",
        fs=fs,
        mount=cmd("findmnt", "-no", "SOURCE,FSTYPE,OPTIONS", "--target", str(mount)),
    )
    for workload, sizes in WORKLOADS:
        source, expected = create_source(mount, fs, sizes)
        sample_methods(mount, fs, workload, sizes, source, expected)
        check_source_deletion(mount, fs, workload, source, expected)
    if fs == "btrfs":
        check_nested_and_reclaim(mount)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="lab directory with mounted images")
    parser.add_argument("filesystems", nargs="*", default=FILESYSTEMS)
    args = parser.parse_args()
    for fs in args.filesystems:
        run(args.root, fs)


if __name__ == "__main__":
    main()
