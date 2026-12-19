#!/usr/bin/env bash
# Read the retained local archive and verify every published row from scratch.
set -eu
umask 077
export PYTHONDONTWRITEBYTECODE=1
archive=$(realpath "${1:?specify archive root}")
extra=$(realpath "${3:?specify link archive root}")
out=$(realpath -m "${2:?specify new result directory}")
mkdir "$out"
cd "$(dirname "$0")"
(cd "$archive" && sha256sum --quiet -c SHA256SUMS)
(cd "$extra" && sha256sum --quiet -c SHA256SUMS)
for group in hd warm cross extra validation software-hd software-cross; do
    prefix=""
    case "$group" in software-*) prefix=native ;; esac
    suffix=${group#software-}
    python3 review.py "$group" "$archive/${prefix}mirror-$suffix" \
        "$archive/${prefix}reference-$suffix" "$archive/${prefix}q40-$suffix" "$out/$group"
    for file in motion.csv detail.csv response.csv common.csv pressure.csv; do
        if [ "$group" = hd ]; then
            head -n 1 "$out/$group/$file" > "$out/$file"
        fi
        tail -n +2 "$out/$group/$file" >> "$out/$file"
    done
done
python3 short.py "$archive" q40 "$out/short.csv"
python3 short.py "$archive" q40 "$out/repeat.csv" --repeat
python3 paired.py "$archive" reference q40 "$out/fixed.csv"
python3 link.py "$archive" "$extra" "$out/link.csv"
for file in motion.csv detail.csv response.csv common.csv pressure.csv short.csv repeat.csv fixed.csv link.csv; do
    cmp "$file" "$out/$file"
done
python3 check.py
