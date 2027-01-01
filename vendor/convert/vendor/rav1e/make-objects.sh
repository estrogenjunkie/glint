#!/bin/sh
# Assembles rav1e's x86 routines for 64-bit Windows into prebuilt/x86_64-windows, so that building
# Glint needs no NASM. Run only to renew them (another rav1e version): on Linux or in WSL, with
# nasm (2.15 or newer), curl, tar and sha256sum.
#
#   sh make-objects.sh
#
# The sources come from rav1e's own package on crates.io, checked against the checksum below (the
# one Cargo records for it). The objects' checksums go to prebuilt/SHA256SUMS, which a test of
# the converter compares with the files. The same NASM gives the same bytes again.
set -eu
version=0.8.1
checksum=43b6dd56e85d9483277cde964fd1bdb0428de4fec5ebba7540995639a21cb32b
here=$(cd "$(dirname "$0")" && pwd)
out="$here/prebuilt/x86_64-windows"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL -o "$work/rav1e.crate" "https://static.crates.io/crates/rav1e/rav1e-$version.crate"
echo "$checksum  $work/rav1e.crate" | sha256sum -c - >/dev/null
tar -xzf "$work/rav1e.crate" -C "$work"
cd "$work/rav1e-$version"

# what rav1e's own build.rs tells the assembler for this target
cat > "$work/config.asm" <<'CONFIG'
%pragma preproc sane_empty_expansion true
%define private_prefix rav1e
%define ARCH_X86_32 0
%define ARCH_X86_64 1
%define PIC 1
%define STACK_ALIGNMENT 16
%define HAVE_AVX512ICL 1
CONFIG

# the files its build.rs lists
files="cdef_avx2 cdef_avx512 cdef_dist cdef_rav1e cdef_sse cdef16_avx2 cdef16_avx512 cdef16_sse
ipred_avx2 ipred_avx512 ipred_sse ipred16_avx2 ipred16_avx512 ipred16_sse itx_avx2 itx_avx512
itx_sse itx16_avx2 itx16_avx512 itx16_sse looprestoration_avx2 looprestoration_avx512
looprestoration_sse looprestoration16_avx2 looprestoration16_avx512 looprestoration16_sse mc_avx2
mc_avx512 mc_sse mc16_avx2 mc16_avx512 mc16_sse me sad_avx sad_sse2 satd satd16_avx2 sse tables"

rm -rf "$out"
mkdir -p "$out"
for f in $files; do
    nasm -f win64 --reproducible -I"$work/" -Isrc/ -o "$out/$f.obj" "src/x86/$f.asm"
done

cd "$here/prebuilt"
sha256sum x86_64-windows/*.obj > SHA256SUMS
echo "Made $(ls x86_64-windows | wc -l) objects with $(nasm -v)"
