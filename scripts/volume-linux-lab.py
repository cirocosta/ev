import concurrent.futures
import ctypes
import errno
import fcntl
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

root = Path(sys.argv[1])
libc = ctypes.CDLL(None, use_errno=True)


def sync(p):
    fd = os.open(p, os.O_RDONLY)
    r = libc.syncfs(fd)
    os.close(fd)
    if r:
        raise OSError(ctypes.get_errno(), "syncfs")


def emit(**kw):
    print(json.dumps(kw), flush=True)


def cmd(*a):
    return subprocess.check_output(a, text=True).strip()


def manifest(p):
    return {
        str(f.relative_to(p)): (
            hashlib.sha256(f.read_bytes()).hexdigest(),
            f.stat().st_mode & 0o777,
            f.stat().st_mtime_ns,
        )
        for f in p.rglob("*")
        if f.is_file()
    }


class UnsupportedCloneError(OSError):
    pass


def transfer(pair, method):
    s, d = pair
    with open(s, "rb") as a, open(d, "wb") as b:
        if method == "clone":
            try:
                fcntl.ioctl(b, 0x40049409, a.fileno())
            except OSError as error:
                if error.errno == errno.EOPNOTSUPP:
                    raise UnsupportedCloneError(error.errno, str(error)) from error
                raise
        elif method == "cfr":
            while os.copy_file_range(a.fileno(), b.fileno(), 1048576):
                pass
        else:
            while data := a.read(1048576):
                b.write(data)
        b.flush()
        os.fsync(b.fileno())
    shutil.copystat(s, d)
    with open(d, "rb") as b:
        os.fsync(b.fileno())


def run(fs):
    if fs not in {"ext4", "xfs", "btrfs"}:
        raise ValueError("expected ext4, xfs or btrfs")
    p = root / fs
    if not os.path.ismount(p) or any(
        entry.name != "lost+found" for entry in p.iterdir()
    ):
        raise ValueError("requires an empty, mounted disposable filesystem")
    device = cmd("findmnt", "-no", "SOURCE", "--target", str(p)).split("[")[0]
    backing = Path(
        cmd("losetup", "--noheadings", "--output", "BACK-FILE", device)
    ).resolve()
    if backing != (root / f"{fs}.img").resolve():
        raise ValueError("mount must use the lab's own loopback image")
    if cmd("findmnt", "-no", "FSTYPE", "--target", str(p)) != fs:
        raise ValueError("unexpected filesystem type")
    emit(
        event="environment",
        fs=fs,
        mount=cmd("findmnt", "-no", "SOURCE,FSTYPE,OPTIONS", "--target", str(p)),
    )
    for workload, sizes in [
        ("small", [4096] * 512),
        ("mixed", [4096] * 256 + [1048576] * 16),
        ("large", [8 * 1048576] * 4),
    ]:
        src = p / "source"
        src.mkdir()
        for i, n in enumerate(sizes):
            f = src / str(i)
            f.write_bytes(os.urandom(n))
            f.chmod(0o640)
            os.utime(f, ns=(1700000000123456789, 1700000000123456789))
        sync(src)
        expected = manifest(src)
        methods = ["rw", "cfr", "clone"] + (["snapshot"] if fs == "btrfs" else [])
        if fs == "btrfs":
            tmp = p / "sub"
            subprocess.run(
                ["btrfs", "subvolume", "create", str(tmp)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            for f in src.iterdir():
                shutil.move(str(f), str(tmp / f.name))
            src.rmdir()
            tmp.rename(src)
            sync(src)
        for rep in range(3):
            for method in methods[rep % len(methods) :] + methods[: rep % len(methods)]:
                for workers in [1] if method == "snapshot" else [1, 2, 4]:
                    dst = p / "destination"
                    t = time.perf_counter()
                    try:
                        if method == "snapshot":
                            subprocess.run(
                                ["btrfs", "subvolume", "snapshot", str(src), str(dst)],
                                check=True,
                                stdout=subprocess.DEVNULL,
                            )
                        else:
                            dst.mkdir()
                            with concurrent.futures.ThreadPoolExecutor(workers) as ex:
                                list(
                                    ex.map(
                                        lambda f, dst=dst, method=method: transfer(
                                            (f, dst / f.name), method
                                        ),
                                        src.iterdir(),
                                    )
                                )
                        before_sync = time.perf_counter()
                        sync(dst)
                        end = time.perf_counter()
                        assert manifest(dst) == expected
                        # mutation independence against base and a second private clone/copy
                        sibling = p / "sibling"
                        sibling.mkdir()
                        f = next(src.iterdir())
                        transfer(
                            (f, sibling / f.name), "clone" if fs != "ext4" else "rw"
                        )
                        original = f.read_bytes()
                        target = dst / f.name
                        with open(target, "r+b") as out:
                            out.write(b"private")
                            out.flush()
                            os.fsync(out.fileno())
                        assert (
                            f.read_bytes() == original
                            and (sibling / f.name).read_bytes() == original
                        )
                        shutil.rmtree(sibling)
                        emit(
                            event="sample",
                            fs=fs,
                            workload=workload,
                            method=method,
                            workers=workers,
                            repeat=rep,
                            files=len(sizes),
                            bytes=sum(sizes),
                            operation_s=before_sync - t,
                            syncfs_s=end - before_sync,
                            total_s=end - t,
                            verified=True,
                        )
                    except UnsupportedCloneError as e:
                        if method == "clone" and fs == "ext4":
                            emit(
                                event="unsupported", fs=fs, method=method, errno=e.errno
                            )
                        else:
                            raise
                    finally:
                        if dst.exists():
                            if method == "snapshot":
                                subprocess.run(
                                    ["btrfs", "subvolume", "delete", str(dst)],
                                    check=True,
                                    stdout=subprocess.DEVNULL,
                                )
                            else:
                                shutil.rmtree(dst)
                        sync(p)
        # source deletion must not invalidate a surviving tree
        survivor = p / "survivor"
        if fs == "btrfs":
            subprocess.run(
                ["btrfs", "subvolume", "snapshot", str(src), str(survivor)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            subprocess.run(
                ["btrfs", "subvolume", "delete", str(src)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
        else:
            survivor.mkdir()
            for f in src.iterdir():
                transfer((f, survivor / f.name), "clone" if fs == "xfs" else "rw")
            shutil.rmtree(src)
        sync(p)
        assert manifest(survivor) == expected
        if fs == "btrfs":
            subprocess.run(
                ["btrfs", "subvolume", "delete", str(survivor)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
        else:
            shutil.rmtree(survivor)
        sync(p)
        emit(event="source_deletion", fs=fs, workload=workload, verified=True)
    if fs == "btrfs":
        base = p / "base"
        nested = base / "nested"
        snap = p / "snap"
        subprocess.run(["btrfs", "subvolume", "create", str(base)], check=True)
        subprocess.run(["btrfs", "subvolume", "create", str(nested)], check=True)
        (nested / "excluded").write_text("nested")
        subprocess.run(
            ["btrfs", "subvolume", "snapshot", str(base), str(snap)], check=True
        )
        assert not (snap / "nested" / "excluded").exists()
        usage_before = cmd("btrfs", "filesystem", "usage", "-b", str(p))
        t = time.perf_counter()
        for q in [snap, nested, base]:
            subprocess.run(["btrfs", "subvolume", "delete", str(q)], check=True)
        deletion = time.perf_counter() - t
        t = time.perf_counter()
        subprocess.run(["btrfs", "subvolume", "sync", str(p)], check=True)
        sync(p)
        emit(
            event="nested_and_reclaim",
            excluded=True,
            delete_s=deletion,
            reclaim_wait_s=time.perf_counter() - t,
            usage_before=usage_before,
            usage_after=cmd("btrfs", "filesystem", "usage", "-b", str(p)),
        )


for fs in sys.argv[2:] or ["ext4", "xfs", "btrfs"]:
    run(fs)
