#!/bin/sh
# SPDX-FileCopyrightText: 2026 Robin Petereit
# SPDX-License-Identifier: Apache-2.0

# Makes assets/demo.gif for the README with the simulated drive. Needs ffmpeg.
set -eu
cd "$(dirname "$0")/.."
frames=$(mktemp -d)
trap 'rm -rf "$frames"' EXIT
JMC_DEMO="$frames" cargo test --release --lib record_demo -- --nocapture
# Without see-through spots: one of them spoils all pictures after it.
ffmpeg -v error -y -framerate 50 -i "$frames/%04d.png" -filter_complex \
    "format=rgb24,scale=1000:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=96:reserve_transparent=0:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
    assets/demo.gif
ls -l assets/demo.gif
