#!/usr/bin/env python3
"""Compare the RGB channels of a Desk CPU PNG and its EGL replay (Pillow)."""
import argparse

from PIL import Image, ImageChops


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cpu_png")
    parser.add_argument("gpu_image")
    parser.add_argument("--tolerance", type=int, default=2)
    parser.add_argument(
        "--caret", nargs=4, type=int, metavar=("X0", "Y0", "X1", "Y1"),
        help="explicit pixel bounds of a known fixture's blinking text caret",
    )
    args = parser.parse_args()
    with Image.open(args.cpu_png) as cpu, Image.open(args.gpu_image) as gpu:
        if cpu.size != gpu.size:
            parser.error(f"dimensions differ: {cpu.size} != {gpu.size}")
        delta = ImageChops.difference(cpu.convert("RGB"), gpu.convert("RGB"))
        if args.caret:
            x0, y0, x1, y1 = args.caret
            if not (0 <= x0 < x1 <= cpu.width and 0 <= y0 < y1 <= cpu.height):
                parser.error("caret rectangle must fit the screenshot")
            if x1 - x0 > 3 or y1 - y0 > 32:
                parser.error("caret rectangle is larger than one caret")
            differing = delta.crop((x0, y0, x1, y1)).getbbox()
            if differing:
                print(f"ignoring only blinking caret rectangle {(x0, y0, x1, y1)}")
            delta.paste(0, (x0, y0, x1, y1))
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
