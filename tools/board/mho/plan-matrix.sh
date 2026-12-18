#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# plan-matrix.sh of the MHO900 (ADR 0067): compare the complete clock program, the command list and the refusal
# of the DHO's plan command. The clock words are calculated by OOS without a unit or calibration files.
#
#   OOS_BOARD=mho tools/plan-matrix.sh [path/to/oos-fpgad] > plan-OLD.txt
set -eu
f=${1:-oos-fpgad}
echo "### help"
"$f" help 2>&1
echo "### plan"
rc=0
"$f" plan 2>&1 || rc=$?
echo "exit $rc"
[ "$rc" = 3 ] || exit 1
echo "### clock-table"
words=$("$f" clock-table)
printf '%s\n' "$words"
# lmk04826::registers: 127 writes, ending with the three SPI lock registers.
printf '%s\n' "$words" | awk '
	NF != 2 || $1 !~ /^R[0-9]+$/ || $2 !~ /^0x[0-9a-f]+$/ || length($2) != 8 { exit 1 }
	NR >= 125 && $1 != "R" (8189 + NR - 125) { exit 1 }
	END { if (NR != 127) exit 1 }'
