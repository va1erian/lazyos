#!/usr/bin/env bash
# Build LTP's syscall tests and its Open POSIX Test Suite as static musl programs.
#
#   build-ltp.sh TARBALL WORK STAGE JOBS EXCLUDE CFLAGS...
#
# Runs in the Ubuntu container tools/ltp/build.py starts, or on a Linux host with
# musl-gcc and the kernel headers. TARBALL is
# already checked against its pin. WORK is wiped. STAGE receives an LTPROOT:
# testcases/bin, testcases/data, testcases/open_posix_testsuite and
# runtest/syscalls. EXCLUDE names the sources left out, one `path<TAB>reason`
# per line.
set -euo pipefail

tarball=$1 work=$2 stage=$3 jobs=$4 exclude=$5
shift 5

if ! command -v musl-gcc >/dev/null || ! command -v make >/dev/null; then
    if [ "${LTP_CONTAINER:-}" != 1 ]; then
        echo "build-ltp: needs musl-gcc and make" >&2
        exit 3
    fi
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
        gcc musl-tools linux-libc-dev make xz-utils bison flex m4 pkg-config >/dev/null
fi

rm -rf "$work" "$stage"
mkdir -p "$work" "$stage"
tar -xJf "$tarball" -C "$work" --strip-components=1
# Strips the carriage returns a Windows checkout adds.
tr -d '\r' <"$exclude" | while IFS=$'\t' read -r path _; do
    case $path in '' | '#'*) continue ;; esac
    rm "$work/$path"
done

# musl has no kernel headers of its own. Only the kernel's directories are
# offered, after musl's: with all of /usr/include in reach, the libraries a host
# happens to have installed would decide which tests exist.
headers=$work/.kernel-headers
mkdir "$headers"
for dir in linux asm-generic mtd rdma misc scsi sound video drm; do
    [ ! -d "/usr/include/$dir" ] || ln -s "/usr/include/$dir" "$headers/$dir"
done
ln -s "/usr/include/$(uname -m)-linux-gnu/asm" "$headers/asm"
cd "$work"
# LTP asks uname which kernel's features to test. LazyOS answers with its own
# version (0.1.0), older than anything LTP runs on, so the library is told the
# Linux it is measured against instead.
kernel=6.12.0
sed -i "s/^\tuname(&uval);/\tuname(\&uval); strcpy(uval.release, \"$kernel\");/" lib/tst_kvercmp.c
grep -q "\"$kernel\"" lib/tst_kvercmp.c || { echo "ltp: tst_kvercmp.c changed" >&2; exit 1; }
PKG_CONFIG_LIBDIR=/nonexistent ./configure CC=musl-gcc --prefix=/ \
    --with-open-posix-testsuite --without-modules --without-tirpc \
    CFLAGS="-O2 -g0 -w $* -idirafter $headers" LDFLAGS=-static \
    ac_cv_lib_crypto_SHA1_Init=no >configure.log 2>&1 ||
    { tail -20 configure.log >&2; exit 1; }

# LTP's directory loops stop at the first program that fails, so a failure is
# fatal here: one more source belongs in EXCLUDE, or a whole tail of tests
# would silently be missing.
step() {
    local log=$1
    shift
    make "$@" >"$log" 2>&1 || { grep -E 'error|\*\*\*' "$log" | head -20 >&2; exit 1; }
}
step lib.log -j"$jobs" -C lib
step libs.log -j"$jobs" -C libs
# runtest/syscalls also names a few tests that live beside the syscalls tree.
for dir in testcases/kernel/syscalls testcases/lib tools/apicmds testcases/kernel/ipc \
    testcases/kernel/security/{dirtyc0w,dirtyc0w_shmem,dirtypipe,prot_hsymlinks}; do
    step "${dir//\//-}.log" -j"$jobs" -C "$dir"
    step "${dir//\//-}-install.log" -C "$dir" install DESTDIR="$stage"
done
step posix.log -j"$jobs" -C testcases/open_posix_testsuite
# Unlike the rest of LTP, this suite's makefiles skip a test that does not
# compile and succeed; the names go to build.py, which lists them as not built.
sed -n 's/ compile FAILED; SKIPPING$//p' posix.log \
    >"$stage/posix-failed.txt"

install -D -m 644 runtest/syscalls "$stage/runtest/syscalls"
posix=testcases/open_posix_testsuite
find $posix/conformance $posix/functional -type f \( -name '*.run-test' -o -name '*.sh' \) \
    -exec cp --parents -t "$stage" {} +
find "$stage" -type f -perm -u+x -exec strip --strip-all {} + 2>/dev/null || true
