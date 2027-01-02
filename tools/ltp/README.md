# Linux Test Project harness

Runs the [Linux Test Project](https://github.com/linux-test-project/ltp)'s
`syscalls` tests and the Open POSIX Test Suite it ships on LazyOS, and fails
when a test that passed no longer does. The ABI bench (`tools/abi`) says whether
a program we wrote runs; LTP says how close each system call is to Linux,
error codes and corner cases included, by a measure we did not write.

```bash
python tools/ltp/run.py --jobs 3                  # everything
python tools/ltp/run.py --smoke --jobs 3          # only what is expected to pass
python tools/ltp/run.py --only 'syscalls/pipe*'   # a few, one line each
python tools/ltp/run.py --only 'posix/sem_*' --no-build   # the image built last
python tools/ltp/run.py --update --jobs 3         # everything, then rewrite expected.tsv
python tools/ltp/test_ltp.py                      # the host side's own tests
```

`--jobs` is guests side by side, 1 GB of RAM each; on a machine shared with
other agents leave it at 1. Results: `target/ltp/report.md`, `results.tsv`,
`times.tsv` (slowest first) and one serial log per boot in `target/ltp/logs/`.

## How it works

1. `build.py` downloads the pinned release, builds it as static musl programs
   (`build-ltp.sh`, in a pinned Ubuntu container, since another GCC or musl gives
   other tests; `musl-gcc` on a Linux host without Docker) and stages them in `target/ltp/root` with `tests.list`, one
   test per line. LTP is GPL-2.0-or-later; it is fetched, never committed.
2. `LAZYOS_LTP=1` puts the tree on the image at `/system/share/ltp`
   (`build_support/ltp_embed.rs`), with an account file that has the `nobody`
   user LTP drops to.
3. The `ltprun` fixture (`tools/abi/fixtures/src/ltprun.rs`) is the image's
   `abi-init`. It runs each test in an empty directory with a time limit, then
   kills and reaps whatever the test left behind, removes its System V objects,
   and prints `LTP:BEGIN`, `LTP:LOG` and `LTP:END` lines.
4. `run.py` boots the image with QEMU's `-snapshot`, so every boot starts from
   the volume as built. Which tests a boot runs is one block of the image
   (`run.cfg`) that `runcfg.py` overwrites in place: no rebuild per shard, and
   after a test that takes the guest down the next boot goes on behind it.

## Statuses

| Status | Meaning |
|---|---|
| `PASS` | The test exited 0. |
| `FAIL` | It ran and LazyOS answered wrongly. |
| `BROK` | It could not get as far as its question (setup failed; Open POSIX `UNRESOLVED`). |
| `CONF` | It decided it does not apply here: a call or option LazyOS does not have. |
| `WARN` | It passed with a warning. |
| `TIMEOUT` | It ran past `--limit` seconds and was killed. |
| `SIGNAL` | It died of a signal. |
| `NOEXEC` | It would not start (a shell test on an image without BusyBox). |
| `HANG`, `CRASH` | It took the guest down: silence, or a kernel panic. |
| `NOTBUILT` | It is in LTP's list but not built; `exclude.tsv` or its architecture says why. |
| `FLAKY` | Only in `expected.tsv`, set by hand with a reason: any result is accepted. |

## The expectations

`expected.tsv` holds the status of every test and the first telling line of its
output. A run fails when a test expected to `PASS` does anything else, when a
test that did not take the guest down before now does, or when a test on record
was not built. A regressed test first runs once more, alone in a fresh guest with
twice the time, and that result counts. A test that improves is reported, not
failed on; `--update` records it. Commit the updated file with the change that
earned it. Never record a regression to get a run green, and never mark a test
`FLAKY` without its reason in the note.

## What a result does not say

- LTP asks the kernel version which features to test. LazyOS's own version
  (0.1.0) would skip nearly all of it, so `build-ltp.sh` tells LTP's library
  Linux 6.12; the tests then ask about features by using them.
- `kconfig` is the kernel configuration LTP reads for the same purpose. Add an
  option when LazyOS gains what it stands for.
- Without KVM or WHPX the guest is slow, and a test with a tight timing
  tolerance may fail for that alone.
- libc-test, musl's own suite, is not covered here.

The idea of a compatibility suite with recorded expectations comes from
[VeridianOS](https://github.com/doublegate/VeridianOS); the code is ours.
