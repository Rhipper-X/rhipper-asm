#!/bin/sh
# Builds ppu.elf from ppu.S and writes ppu.expected, what a reference processor makes of it: a
# line of 32 bytes for each routine, its name and the sum of its records. The records themselves
# go to the file named as the first argument, if one is, to find which record of a routine differs.
#
# The reference is the model nearest the console's processor that has the vector unit.
#
# Needs clang, ld.lld and qemu-ppc64-static.
set -e
cd "$(dirname "$0")"
clang --target=powerpc64-unknown-linux-gnu -mcpu=pwr7 -mabi=elfv2 -c ppu.S -o ppu.o
ld.lld -static -e _start ppu.o -o ppu.elf
rm ppu.o
qemu-ppc64-static -cpu 970fx ./ppu.elf > ppu.expected 2> "${1:-/dev/null}"
