#!/usr/bin/env python3
"""Compare the RGB channels of a Desk CPU PNG and its EGL replay (Pillow)."""
import argparse

from PIL import Image, ImageChops


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cpu_png")
    parser.add_argument("gpu_image")
    parser.add_argument("--tolerance", type=int, default=2)
    args = parser.parse_args()
    with Image.open(args.cpu_png) as cpu, Image.open(args.gpu_image) as gpu:
        if cpu.size != gpu.size:
            parser.error(f"dimensions differ: {cpu.size} != {gpu.size}")
        delta = ImageChops.difference(cpu.convert("RGB"), gpu.convert("RGB"))
        maxima = [maximum for _, maximum in delta.getextrema()]
        # Max across all channels per pixel, without a list of Python tuples.
        channels = delta.split()
        worst = ImageChops.lighter(ImageChops.lighter(*channels[:2]), channels[2])
        histogram = worst.histogram()
        limit = min(255, max(0, args.tolerance))
        fail = sum(histogram[limit + 1 :])
        print(
            f"{cpu.width}×{cpu.height}: exact pixels={histogram[0]}, "
            f"RGB maxima={maxima}, pixels > {limit}={fail}"
        )
        return int(fail > 0)


if __name__ == "__main__":
    raise SystemExit(main())
