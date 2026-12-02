#!/usr/bin/env bash

# Writes the disk image that KIDNEYOS_TEST=ata attaches as a second disk (see
# kernel/src/drivers/ata/ata_core.rs): 64 sectors, each starting with
# "KidneyOS ATA test disk, sector N.", and an MBR (in sector 0) with one
# partition, of type 0x83, from sector 8 to the end.
#
# Usage: build-support/make-ata-test-disk.bash IMAGE

set -euo pipefail

[[ $# -eq 1 ]] || {
  echo "Usage: $0 IMAGE" >&2
  exit 2
}
image=$1
tmp=$image.tmp
sectors=64

: >"$tmp"
for ((i = 0; i < sectors; i++)); do
  text="KidneyOS ATA test disk, sector $i."
  {
    printf '%s' "$text"
    head -c $((512 - ${#text})) /dev/zero
  } >>"$tmp"
done

# Writes the bytes of the printf format $2 at offset $1.
poke() {
  # shellcheck disable=SC2059 # The format is the data.
  printf "$2" | dd of="$tmp" bs=1 seek="$1" conv=notrunc status=none
}
# The first partition table entry is at 446: the type at +4, the first sector
# at +8 and the size at +12 (little-endian). The signature is at 510.
poke 450 '\x83'
poke 454 '\x08\x00\x00\x00\x38\x00\x00\x00'
poke 510 '\x55\xaa'

mv "$tmp" "$image"
