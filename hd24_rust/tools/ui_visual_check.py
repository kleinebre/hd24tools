#!/usr/bin/env python3
import argparse
from pathlib import Path

import numpy as np
from PIL import Image


def parse_crop(value):
    if not value:
        return None
    parts = [int(part) for part in value.split(",")]
    if len(parts) != 4:
        raise ValueError("crop must be x,y,w,h")
    return tuple(parts)


def parse_region(value):
    name, bounds = value.split(":", 1)
    y0, y1 = [int(part) for part in bounds.split(",")]
    return name, y0, y1


def load_image(path, crop):
    image = Image.open(path).convert("RGB")
    if crop:
        x, y, width, height = crop
        image = image.crop((x, y, x + width, y + height))
    return np.asarray(image)


def runs(active):
    found = []
    start = None
    for index, value in enumerate(active):
        if value and start is None:
            start = index
        if not value and start is not None:
            found.append((start, index - 1))
            start = None
    if start is not None:
        found.append((start, len(active) - 1))
    return found


def merge_runs(segments, gap):
    merged = []
    for start, end in segments:
        if merged and start - merged[-1][1] - 1 <= gap:
            merged[-1] = (merged[-1][0], end)
        else:
            merged.append((start, end))
    return merged


def colored_runs(image, y0, y1, saturation):
    region = image[y0:y1]
    spread = region.max(axis=2).astype(np.int32) - region.min(axis=2).astype(np.int32)
    bright = region.max(axis=2) > 80
    columns = ((spread > saturation) & bright).sum(axis=0)
    return runs(columns > 1)


def describe(name, segments):
    centers = [(start + end) / 2 for start, end in segments]
    pitches = [round(b - a, 1) for a, b in zip(centers, centers[1:])]
    print(f"{name}: count={len(segments)}")
    print(f"  spans={segments}")
    print(f"  centers={[round(value, 1) for value in centers]}")
    print(f"  pitches={pitches}")
    if len(centers) >= 3:
        slope, intercept = np.polyfit(range(len(centers)), centers, 1)
        residuals = [value - (slope * index + intercept) for index, value in enumerate(centers)]
        print(f"  slope={slope:.2f} max_residual={max(abs(value) for value in residuals):.2f}")


def find_template(image, template_path, threshold, color_tolerance):
    template = np.asarray(Image.open(template_path).convert("RGBA"), dtype=np.int16)
    height, width = template.shape[:2]
    if height > image.shape[0] or width > image.shape[1]:
        return []
    pattern = template[:, :, :3][None, None, :, :, :]
    mask = template[:, :, 3] >= 128
    mask_area = int(mask.sum())
    if mask_area == 0:
        return []
    source = image.astype(np.int16)
    score_chunks = []
    for top in range(0, source.shape[0] - height + 1, 64):
        bottom = min(top + 64, source.shape[0] - height + 1)
        windows = np.lib.stride_tricks.sliding_window_view(
            source[top:bottom + height], (height, width), axis=(0, 1)
        )
        windows = np.moveaxis(windows, 2, -1)
        matches = np.max(np.abs(windows - pattern), axis=4) <= color_tolerance
        score_chunks.append(np.count_nonzero(matches & mask, axis=(2, 3)) / mask_area)
    scores = np.vstack(score_chunks)
    positions = np.argwhere(scores >= threshold)
    candidates = sorted(
        ((float(scores[y, x]), int(x), int(y)) for y, x in positions),
        reverse=True,
    )
    chosen = []
    for score, x, y in candidates:
        if all(abs(x - cx) > width // 2 or abs(y - cy) > height // 2 for _, cx, cy in chosen):
            chosen.append((score, x, y))
    return sorted((x, y, width, height, score) for score, x, y in chosen)


def describe_matches(path, matches):
    print(f"{Path(path).name}: count={len(matches)}")
    if not matches:
        return
    centers = [x + width / 2 for x, _, width, _, _ in matches]
    print(f"  boxes={[(x, y, w, h) for x, y, w, h, _ in matches]}")
    print(f"  centers={[round(value, 1) for value in centers]}")
    print(f"  scores={[round(score, 3) for _, _, _, _, score in matches]}")
    if len(centers) >= 3:
        slope, intercept = np.polyfit(range(len(centers)), centers, 1)
        residuals = [value - (slope * index + intercept) for index, value in enumerate(centers)]
        print(f"  slope={slope:.2f} max_residual={max(abs(value) for value in residuals):.2f}")


def color_runs(values, min_run):
    segments = []
    start = 0
    for index in range(1, len(values) + 1):
        if index == len(values) or not np.array_equal(values[index], values[start]):
            if index - start >= min_run:
                color = tuple(int(channel) for channel in values[start])
                segments.append((start, index - 1, "#%02x%02x%02x" % color))
            start = index
    return segments


def describe_scan(image, axis, index, min_run, max_runs):
    values = image[index, :, :] if axis == "row" else image[:, index, :]
    segments = color_runs(values, min_run)
    print(f"{axis} {index}: count={len(segments)}")
    for start, end, color in segments[:max_runs]:
        print(f"  {start}-{end} {color}")


def main():
    parser = argparse.ArgumentParser(
        description="Measure widget geometry from screenshots without viewing them."
    )
    parser.add_argument("image", help="screenshot path")
    parser.add_argument("--crop", default=None, help="crop as x,y,w,h")
    parser.add_argument(
        "--region",
        action="append",
        default=[],
        help="colored-run band as name:y0,y1",
    )
    parser.add_argument(
        "--template",
        action="append",
        default=[],
        help="GIF or PNG template to match",
    )
    parser.add_argument("--saturation", type=int, default=40)
    parser.add_argument("--merge-gap", type=int, default=0)
    parser.add_argument("--threshold", type=float, default=0.9)
    parser.add_argument("--color-tol", type=int, default=0)
    parser.add_argument("--match-y0", type=int, default=0)
    parser.add_argument("--match-y1", type=int, default=None)
    parser.add_argument("--max-matches", type=int, default=40)
    parser.add_argument("--row", type=int, action="append", default=[])
    parser.add_argument("--col", type=int, action="append", default=[])
    parser.add_argument("--min-run", type=int, default=2)
    parser.add_argument("--max-runs", type=int, default=80)
    args = parser.parse_args()
    image = load_image(args.image, parse_crop(args.crop))
    for index in args.row:
        describe_scan(image, "row", index, args.min_run, args.max_runs)
    for index in args.col:
        describe_scan(image, "col", index, args.min_run, args.max_runs)
    regions = [parse_region(region) for region in args.region]
    if not regions:
        regions = [("full", 0, image.shape[0])]
    for name, y0, y1 in regions:
        segments = colored_runs(image, y0, y1, args.saturation)
        describe(name, merge_runs(segments, args.merge_gap))
    match_y1 = args.match_y1 if args.match_y1 is not None else image.shape[0]
    for path in args.template:
        matches = find_template(image, path, args.threshold, args.color_tol)
        matches = [match for match in matches if args.match_y0 <= match[1] <= match_y1]
        describe_matches(path, matches[:args.max_matches])


if __name__ == "__main__":
    main()
