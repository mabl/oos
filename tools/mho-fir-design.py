#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Generate the ordinary 1 GSa/s MHO900 wideband FIR designs (no instrument inputs)."""

import argparse
import re
from pathlib import Path

import numpy as np
from scipy.optimize import linprog
from scipy.signal import resample_poly

UNITY = 1 << 22
COUNT = 64
CENTER = 32
ADC_RATE_MHZ = 4000
OUTPUT_RATE_MHZ = 1000
KNOT_STEP_MHZ = ADC_RATE_MHZ / COUNT

# These are *compensation* gains (dB) and phases (degrees), i.e. inverse
# analogue distortion relative to DC and the slot-32 time origin, on the
# 4 GSa/s prototype grid. They are inferred, not connector measurements.
# The 250 MHz knots exclude the separately constructed bandwidth stage.
CORRECTION_250 = (
    (0.071, 2.33), (0.415, 4.87), (0.616, 8.45),
    (0.910, 14.93), (1.364, 23.10), (1.635, 25.11),
)
CORRECTION_350 = (
    (0.053, -4.12), (-0.052, -7.98), (0.298, -9.73), (1.014, -6.57),
    (0.931, -1.12), (1.425, -1.97), (3.089, -3.04), (4.220, -11.71),
    (4.448, -18.37), (5.668, -6.96), (7.948, -18.94), (8.983, -43.23),
    (8.780, -57.27),
)
CORRECTION_500 = (
    (-0.050, -4.73), (-0.034, -9.52), (0.016, -12.04), (-0.181, -8.45),
    (0.289, -4.31), (1.178, -4.36), (1.569, -4.04), (2.165, -12.92),
    (2.127, -19.11), (2.999, -5.22), (5.226, -11.59), (5.901, -35.55),
    (5.423, -47.79), (5.128, -46.25),
)

PASS_ERROR = 1 - 10 ** (-0.05 / 20)
SLOPE_ERROR = 0.049


def bandwidth_stage(pass_mhz, stop_mhz, stop_weight, rate_mhz):
    """Type II least squares: integrated passband error plus weighted stopband error."""
    half = np.arange(10) - 9.5
    pass_edge, stop_edge = pass_mhz / rate_mhz, stop_mhz / rate_mhz

    def gram(edge):
        return edge * (np.sinc(2 * edge * (half[:, None] + half))
                       + np.sinc(2 * edge * (half[:, None] - half)))

    independent = np.linalg.solve(
        gram(pass_edge) + stop_weight * (0.5 * np.eye(10) - gram(stop_edge)),
        pass_edge * np.sinc(2 * pass_edge * half),
    )
    return np.r_[independent, independent[::-1]]


def correction(knots, taper_mhz):
    """Extend the last complex knot with a cosine-squared taper, then zero."""
    f = np.arange(CENTER + 1) * KNOT_STEP_MHZ
    db, angle = np.array(((0.0, 0.0), *knots)).T
    knot = np.minimum(np.arange(len(f)), len(db) - 1)
    fraction = np.clip((f - (len(db) - 1) * KNOT_STEP_MHZ) / (taper_mhz - (len(db) - 1) * KNOT_STEP_MHZ), 0, 1)
    value = 10 ** (db[knot] / 20) * np.exp(1j * np.deg2rad(angle[knot]))
    return f, np.where(f < taper_mhz, value * np.cos(np.pi / 2 * fraction) ** 2, 0)


def normalize(taps):
    return taps / taps.sum()


def centered(taps):
    spare = COUNT - len(taps)
    return np.pad(taps, (spare // 2, (spare + 1) // 2))


def decimate(taps, factor):
    """Phase-zero Kaiser-5 resampler (20*factor+1 taps, zero extension)."""
    return resample_poly(taps, 1, factor, window=("kaiser", 5.0), padtype="constant")


def prototype(knots, taper_mhz, stage=None):
    f, spectrum = correction(knots, taper_mhz)
    if stage is not None:
        # Remove the stage's delay but retain its sign across its zeros.
        n = np.arange(len(stage)) - (len(stage) - 1) / 2
        spectrum *= np.cos(2 * np.pi * np.outer(f / ADC_RATE_MHZ, n)) @ normalize(stage)
    return np.roll(np.fft.irfft(spectrum, n=COUNT), CENTER)


def reference_250():
    stage = bandwidth_stage(180, 330, 0.002, ADC_RATE_MHZ)
    base = prototype(CORRECTION_250, 750, stage)
    # Keep both rate conversions to isolate the proven DC defect. The
    # reference saturates at the tap rail before the DC deficit is removed.
    h = centered(normalize(decimate(centered(normalize(decimate(base, 2))), 4)))
    return normalize(np.clip(h, -1, 1 - 1 / UNITY))


def reference_full(knots):
    stage = bandwidth_stage(340, 490, 0.02, OUTPUT_RATE_MHZ)
    return centered(normalize(np.convolve(decimate(prototype(knots, 1750), 4), stage)))


def comparison(reference, band_mhz, upper_error, resolution):
    """Rows for passband gain error, passband slope error and absolute upper-band error."""
    boundary = band_mhz / OUTPUT_RATE_MHZ
    f = np.unique(np.r_[np.arange(resolution // 2 + 1) / resolution, boundary])
    n = np.arange(COUNT) - CENTER
    h = np.exp(-2j * np.pi * np.outer(f, n))
    in_band = f <= boundary
    h_in = h[in_band]
    h_prime = h_in * (-1j * n)
    target = h_in @ reference
    relative = h_in / target[:, None]
    relative_prime = (h_prime - relative * (h_prime @ reference)[:, None]) / target[:, None]
    return relative / PASS_ERROR, relative_prime / SLOPE_ERROR, h[~in_band] / upper_error


def minimax(reference, band_mhz, upper_error):
    """Continuous constrained minimax using LP cuts at complex error peaks."""
    blocks = comparison(reference, band_mhz, upper_error, 4096)
    lhs, rhs = [], []

    def add(row):
        lhs.append(np.r_[row, -row, -1])
        rhs.append(row @ reference)

    for block in blocks:
        count = int(np.ceil(48 * len(block) / 2048)) + 1
        for i in np.unique(np.linspace(0, len(block) - 1, count).astype(int)):
            row = block[i]
            for axis in (row.real, -row.real, row.imag, -row.imag):
                add(axis)

    # Positive/negative parts, then J. This slightly conservative L1 bound
    # uses both rails as 32768 and reserves 64 words plus quantization.
    norm = np.r_[np.ones(2 * COUNT), 0]
    dc = np.r_[np.ones(COUNT), -np.ones(COUNT), 0]
    norm_cap = (2 * UNITY * 0.99 - 64 - COUNT) / UNITY
    bounds = [(0, 1 - 1 / UNITY)] * COUNT + [(0, 1)] * COUNT + [(0, None)]
    for _ in range(160):
        result = linprog(
            np.r_[np.zeros(2 * COUNT), 1], A_ub=[norm, *lhs], b_ub=[norm_cap, *rhs],
            A_eq=[dc], b_eq=[1], bounds=bounds, method="highs-ds",
            options={"primal_feasibility_tolerance": 1e-9, "dual_feasibility_tolerance": 1e-9},
        )
        if not result.success:
            raise RuntimeError(result.message)
        taps = result.x[:COUNT] - result.x[COUNT:2 * COUNT]
        peak = 0.0
        for block in blocks:
            error = block @ (taps - reference)
            mod = np.abs(error)
            peak = max(peak, mod.max())
            maximum = (mod >= np.r_[-1, mod[:-1]]) & (mod >= np.r_[mod[1:], -1])
            for i in np.flatnonzero(maximum & (mod > result.fun + 1e-6)):
                add((block[i] * error[i].conjugate() / mod[i]).real)
        if peak - result.fun <= max(2e-6, 1e-5 * result.fun):
            return taps
    raise RuntimeError("minimax refinement did not converge")


def words(taps, total):
    raw = total * taps
    coefficients = np.floor(raw).astype(np.int64)
    deficit = total - coefficients.sum()
    if not 0 <= deficit <= COUNT:
        raise ValueError(f"invalid quantization remainder {deficit}")
    coefficients[np.argsort(coefficients - raw, kind="stable")[:deficit]] += 1
    return coefficients


def designs(optimize=True):
    h250 = reference_250()
    h350 = reference_full(CORRECTION_350)
    h500 = reference_full(CORRECTION_500)
    # 350 and 500 already satisfy the continuous constraints at their
    # selected scales. Their own target is the zero-error optimum.
    return (
        ("LIMIT_250", UNITY, h250, 250, 0.040, minimax(h250, 250, 0.040) if optimize else None),
        ("FULL_350", 7 * UNITY // 8, h350, 350, 0.020, h350),
        ("FULL_500", UNITY, h500, 400, 0.020, h500),
    )


def verify(coefficients, total, target, band_mhz, upper_error):
    if len(coefficients) != COUNT or sum(coefficients) != total:
        raise ValueError("incorrect tap count or DC gain")
    if min(coefficients) < -UNITY or max(coefficients) >= UNITY:
        raise ValueError("tap outside signed 23-bit range")
    p = sum(c for c in coefficients if c > 0)
    n = -sum(c for c in coefficients if c < 0)
    occupancy = max(32768 * p + 32752 * n, 32752 * p + 32768 * n) + UNITY // 2
    if 100 * occupancy > 99 * (1 << 38):
        raise ValueError("less than 1% wrap margin")
    delta = coefficients / total - target
    j = max(np.abs(block @ delta).max() for block in comparison(target, band_mhz, upper_error, 131072))
    if j > 1:
        raise ValueError(f"excessive response error against the design target: {j:g}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", type=Path, help="require identical regenerated tap words")
    mode.add_argument("--verify", type=Path, help="verify the committed tap words without rerunning the solver")
    args = parser.parse_args()
    source = args.check or args.verify
    committed = {}
    if source:
        blocks = re.findall(r"const (\w+): \[i32; TAPS\] = \[([-\d,\s]+)\];", source.read_text())
        committed = {name: np.array([int(w) for w in block.split(",") if w.strip()]) for name, block in blocks}
        if len(committed) != len(blocks):
            raise SystemExit(f"{source}: duplicate FIR design")
    output = [
        "// Copyright (C) 2026 dekajoule",
        "// SPDX-License-Identifier: GPL-2.0-or-later",
        "",
        "//! Normal FIR candidates generated by `tools/mho-fir-design.py` from the compensation and bandwidth stages.",
        "",
        "use super::TAPS;",
    ]
    for name, total, target, band_mhz, upper_error, taps in designs(optimize=args.verify is None):
        if args.verify:
            verify(committed.pop(name), total, target, band_mhz, upper_error)
            continue
        coefficients = words(taps, total)
        verify(coefficients, total, target, band_mhz, upper_error)
        if args.check:
            if not np.array_equal(committed.pop(name), coefficients):
                raise SystemExit(f"{source}: generated {name} words differ")
            continue
        output.extend(("", f"pub(super) const {name}: [i32; TAPS] = ["))
        row = ""
        for c in coefficients:
            token = f"{c},"
            if len(row) + 1 + len(token) > 120:
                output.append(row)
                row = ""
            row += f" {token}" if row else f"    {token}"
        output.extend((row, "];"))
    text = "\n".join(output) + "\n"
    if not source:
        print(text, end="")
    elif committed:
        raise SystemExit(f"{source}: unexpected FIR designs: {', '.join(committed)}")


if __name__ == "__main__":
    main()
