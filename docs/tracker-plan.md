# Tracker module player (`modplay`)

A small ProTracker `.mod` player whose job is to **demonstrate the LazyOS audio
stack end to end**: file read from the VFS, in-process mixing, a paced stream to
`sndd` over `os.lazy.audio.v1`, and a verdict from the sound harness. It is a
demo, not a music app: 4-channel ProTracker only. The desktop player is a
LazyRAD app over the same library ([`lazyrad-modplay.md`](lazyrad-modplay.md)).

## Why a tracker

- Mixing is cheap and integer-only, which suits userspace being soft-float
  (`libs/pcm`: "everything here is fixed point").
- Timing is derived from frames produced, not from sleeping, so the 10 ms clock
  granularity and lost ticks (#344) do not matter.
- It needs exactly the things a real client needs: a stream, a ring, pacing,
  clean shutdown, a volume, and a data file. Each missing piece is a filed gap.

## State

| Piece | Status |
|---|---|
| `sndd` + `os.lazy.audio.v1` (`idl/audio.midl`) | the hardware stream API |
| Mixing, volume, many streams | the system mixer `audiod` ([audio-plan.md](audio-plan.md)): per-stream and master volume |
| Client library | `libs/audioclient` `PlaybackStream`; `modplay`'s `Sink` (`user/src/bin/modplay/sink.rs`) wraps it |
| Stream events | `system/audio/{card}/event` carries underruns (`AudioEvent`) |
| `libs/modplay` | parser, mixer, effects, `Options { loops, separation }`, per-channel mute and levels; unit and seeded-fuzz tests, a `fuzz/` target |
| `/system/bin/modplay` | `modplay <file.mod> [loops=<n>] [sep=<0-100>]` and the built-in `modplay selftest` melody |
| Verification | `python tools/sound/run.py --modplay` records QEMU's output and `analyze_wav.py` checks the note sequence |

## Design

### `libs/modplay` (`no_std` + `alloc`, no I/O, host-testable)

The library never touches the OS. It turns bytes into samples:

```rust
let module = Module::parse(&bytes)?;            // validated, owns pattern + sample data
let mut p = Player::new(&module, 48_000);       // fixed-point, deterministic
loop {
    let n = p.render(&mut buf);                 // interleaved stereo i16, returns frames written
    if n == 0 { break }                         // song ended (or loops, see Options)
}
p.position();                                   // (order, row) for a UI
```

Source split (each file under 500 lines): `module.rs` (header, sample table,
patterns), `parse.rs` (validation), `effects.rs`, `mixer.rs` (voices,
resampling, panning), `tables.rs` (period table, sine, finetune), `player.rs`
(tick/row sequencing).

Decisions:

- **Format scope:** `M.K.` / `M!K!` / `4CHN`, 31 samples. 6/8-channel and
  `FLT4` are rejected with a distinct error, not misplayed. Later extension.
- **Effects:** arpeggio, slide up/down, tone portamento, vibrato, volume
  slide, set volume, position jump, pattern break, set speed/tempo, `E6` loop,
  `E9` retrigger, `EC` cut, `ED` delay, fine slides. Unsupported effects are
  ignored and counted, never an error.
- **Timing:** samples per tick = `rate * 5 / (2 * bpm)` with the remainder
  carried, so no float and no drift.
- **Mixing:** per-voice 16.16 fixed-point position and increment
  (`PAL_CLOCK / (period * 2) / rate`), linear interpolation optional, Amiga
  hard panning (L R R L) with a 0-100% stereo-separation option, 32-bit
  accumulator, saturating narrow to i16.
- **Untrusted input:** the file is attacker-controlled. Bound the pattern
  count (<= 128), clip sample lengths to the bytes actually present, validate
  loop start/length, reject truncation with a typed `ModError`, and never index
  by file-supplied values unchecked. No panics on any input (fuzzed, below).
- **Songs that never end:** `Options { loops: Option<u32> }`; the end is
  detected by revisiting an `(order, row)` after a jump, otherwise the demo
  would play forever on looping modules.

### `user/src/bin/modplay.rs` (native, like `beep`)

```
modplay /assets/demo.mod [--loops N] [--volume 0-100] [--rate 48000]
```

Reads the file (`user/src/files.rs::read_all`), parses, opens a 48 kHz stereo
S16Le stream, renders one period at a time into the ring and commits it.
Pacing is on `Position` (never exceeds `consumed`, so it is safe). Prints
serial markers: `MODPLAY:LOAD:<title>`, `MODPLAY:PLAY`, `MODPLAY:ROW:<order>:<row>`
(rate-limited), `MODPLAY:DONE:underruns=<n>`. Keep the stream busy: `sndd`
reclaims a stream idle for 10 s, so the player must never stall mid-song.

The `Sink` wraps `libs/audioclient`'s `PlaybackStream` (`write(&[i16])`).

### Demo content

A real module file is not needed to prove the pipeline, and licensing is
cleaner without one: `libs/modplay/examples/gen_selftest.rs` generates the
single-voice melody embedded as `user/src/bin/modplay/selftest.mod` (seven
notes the harness checks). The player app's sample modules ship through the
asset manifest with their licences.

## Verification

Per `AGENTS.md`, audio claims are judged by the recording, not serial markers.

1. **Library unit tests** (`cargo test -p modplay`): parse good/bad headers;
   period-to-frequency for known notes (A-3 = 440 Hz at period 428 with the
   PAL clock); volume and panning math; speed/tempo; `B`/`D` flow; loop
   detection; every effect against a hand-computed trace.
2. **Golden render:** the synthetic module rendered on the host; assert the
   dominant frequency per row window and the sample count, plus a checked-in
   hash to catch accidental behaviour change.
3. **Known-bad inputs:** empty file, truncated mid-pattern, 0 and 255 song
   length, order table pointing past the pattern count, sample length larger
   than the file, loop beyond sample end.
4. **Fuzz** (`fuzz/` crate, `fuzz::run(&[u8])` shared with seeded in-tree
   tests, seeds in `fuzz/seeds/modplay`): parse then render N frames; must
   never panic or allocate unboundedly.
5. **Soak:** render several hours of audio from looping modules in release;
   assert no panic, bounded memory and constant per-call work.
6. **Guest, audible:** `tools/sound/run.py --modplay` boots with
   `LAZYOS_SOUND=1`, runs `modplay selftest`, records the WAV, and
   `analyze_wav.py` checks the note sequence (windowed dominant frequency
   matches the song's notes in order), no long silence, and `underruns=0`.
   The desktop player has its own judge (`tools/lazyrad/modjudge.py`,
   `modplayer_run.py`).

## Status

The library and the guest player are built and verified as above. Not built:
6/8-channel formats and the soak of several hours of looping audio (the
fuzz and seeded tests cover bounds).

## Out of scope

`.xm/.it/.s3m`, sample-accurate Amiga filter emulation, capture, and any
kernel change.
