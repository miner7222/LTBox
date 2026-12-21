# Vendored `qdl`

> **Local change: `bincode` removed.** Upstream `qdl` (de)serializes the Sahara
> packet structs and the cpio `newc` header with `bincode` 1.x, which is
> unmaintained (RUSTSEC-2025-0141; its 3.0.0 release is only a `compile_error!`).
> LTBox replaced it with explicit little-endian encode/decode in `src/wire.rs`
> and `src/sahara.rs` / `src/lib.rs` (`serde` and `serde_repr` went with it), and
> bumped `xmltree` 0.11 to 0.12. Golden-byte tests in `src/sahara.rs` (`golden`)
> and `src/lib.rs` (`cpio_golden`) pin the wire format. When re-vendoring, do
> not reintroduce `bincode`; re-apply this change instead.

This is a vendored copy of the `qdl` crate from
[`qualcomm/qdlrs`](https://github.com/qualcomm/qdlrs) (Sahara / Firehose
EDL transport), licensed BSD-3-Clause (see `LICENSE`).

## Why vendored

The EDL flash path needs fixes that are not yet in an upstream release,
and `qualcomm/qdlrs` is not pushable by us. Vendoring keeps the build
reproducible (no external fork repo, no submodule fetch in CI) while
carrying the minimal patches we need.

## Source

- Upstream: `qualcomm/qdlrs` `main` at `6f9d0e2` (release `v0.1.1`).
  Everything under `src/` matches that revision except the local patches
  listed below.
- Only the `qdl` library crate files under `qdl/src/` and the crate
  `Cargo.toml` were vendored. Upstream CLI files under `cli/` were not
  copied into this vendor tree.
- The standalone vendored `Cargo.toml` omits upstream's `README.md`
  pointer because that one-line README is not copied, and keeps
  `publish = false`, which upstream dropped in `v0.1.1`.
- Intervening repository-only files outside the library crate (for
  example workflows and agent docs) were not copied.

## Local patches

- **Guard raw transfers (G1-06)** (`src/lib.rs`, `src/types.rs`). Block XML
  while awaiting a raw command response, during transfer and after loss of
  sync. On source errors, zero-complete the payload and consume the final
  response before reporting failure; a parsed final ACK or NAK returns the
  channel to command mode. A failed raw read also blocks reset. Deliberate:
  an `AttemptRestart` answering a raw command cannot trigger its automatic
  reset (the guard refuses the XML) and the channel is left blocked, so the
  user power-cycles instead of risking XML inside a raw stream.
- **Complete short writes (G1-M1)** (`src/lib.rs`, `src/usb.rs`). Retry partial
  and interrupted writes. USB submits one terminator per complete buffer.
- **Detect truncated images (G1-05)** (`src/lib.rs`). LTBox supplies the
  remaining source length to `firehose_program_storage_planned`. Cut at the
  target size and pad only after the planned bytes. Unknown-length readers
  retain the original EOF padding behavior.
- **Validate payload geometry (G1-08)** (`src/lib.rs`, `src/parsers.rs`). Reject
  zero, sub-sector, unaligned and over-16-MiB accepted payloads before use.
  The advertised maximum only picks the renegotiation target, capped at
  16 MiB and rounded down to whole sectors; an unusable value skips it.
- **Honor configure responses (G1-07)** (`src/parsers.rs`). The status must
  parse. A NAK naming `MaxPayloadSizeToTargetInBytes` adopts that size (the
  device auto-reconfigured); a NAK without it resets to EDL and fails, as
  upstream. A NAKed renegotiation keeps the accepted size; a malformed or
  missing answer fails.
- **Bound response parsing (G1-10)** (`src/lib.rs`). Limit each XML document
  to 1 MiB and reject a `<data>` packet with no element child (a comment or
  text alone now fails instead of being skipped). An overall 30-minute
  deadline per response stops endless `<log>`/AttemptRetry streams; the
  10 s USB read timeout still applies to a silent device.

- **Keep Sahara failure details** (`src/sahara.rs`). A failed End of Image
  response reports the image ID and status supplied by the device (#130).
  See `crates/ltbox-device/tests/qdl_hostile_device.rs`.

- **Refuse unsolicited ramdumps and unsafe dump names** (`src/sahara.rs`).
  `sahara_run` rejects `SaharaMemDebug64` unless the caller asked for
  `SaharaMode::MemoryDebug`; LTBox only uploads programmers, so a device could
  otherwise make the host write files it names. `sahara_dump_regions` also
  refuses a table entry whose file name has a separator, drive prefix, control
  character or is `.`/`..`. Upstream `v0.1.1` added `get_path_from_device`
  for the same purpose; it is merged and builds the path, but it accepts
  control characters and, off Windows, `:`, so the stricter local check stays
  in front of it. Tests: `ramdump_names_must_stay_inside_the_output_directory`
  and `crates/ltbox-device/tests/qdl_hostile_device.rs`.
- **Bound `firehose_reset` re-entry** (`src/lib.rs`). A NAK or `AttemptRestart`
  answering the reset itself called `firehose_reset` again; a device that kept
  refusing recursed until the stack overflowed and aborted the process. A
  thread-local guard makes the nested attempt fail instead. Test:
  `crates/ltbox-device/tests/qdl_hostile_device.rs`.
- **Structured GUI operation logs** (`src/operation_log.rs`, `src/lib.rs`,
  `src/parsers.rs`, `src/sahara.rs`). An optional observer receives throttled
  storage/Sahara-dump byte counts and protocol diagnostics. When installed, it
  replaces native progress bars; standalone consumers keep terminal
  output. Transfer counts never imply a successful final ACK. Short transfers
  emit no progress rows, and longer transfers preserve their last byte count
  on both success and error. Sahara completion and Firehose version messages
  become neutral diagnostics. Existing transport and write-start callbacks
  are unchanged.

- **Preserve every byte when dumping storage** (`src/lib.rs`).
  `firehose_read_storage` uses `write_all` for each received chunk before
  advancing its byte count. A short output write is retried, while a zero-length
  write or output error aborts the dump instead of silently discarding bytes.
  Regression tests live in `crates/ltbox-device/tests/firehose_read.rs` so they
  run with the LTBox workspace tests.
- **Drop the redundant explicit ZLP in `firehose_program_storage`**
  (`src/lib.rs`). The USB `Write` impl already terminates every transfer
  via `EndpointWrite::submit_end()` — a zero-length packet when the
  payload is a multiple of the bulk max-packet size, a short packet
  otherwise. The extra explicit `channel.write(&[])` put a second, stray
  zero-length OUT transfer on the wire; after a packet-aligned partition
  Firehose has already byte-counted all its sectors and stops reading the
  OUT endpoint, so that stray ZLP stalls the next `<program>` write
  indefinitely (the endpoint write timeout does not cancel the queued
  transfer). Symptom: a multi-partition flash hung on the partition after
  the first packet-aligned one (e.g. `xbl_config_a`, 245760 B = exact
  512-multiple). Upstream still sends this ZLP, so this is a deliberate
  behavioural divergence that must be re-applied on every re-sync.
- **Make the serial backend tolerant enough for Qualcomm kernel-driver mode**
  (`src/serial.rs`). LTBox opens the port with an identity configuration,
  applies raw mode + 115200 baud best-effort, and sets explicit read/write
  timeouts. This keeps the serial path usable when the user selects Qualcomm's
  kernel driver family while avoiding hard failure on hosts whose serial
  driver rejects one of the advisory termios settings.
- **Add `firehose_program_storage_with_progress`** (`src/lib.rs`). Additive
  API that accepts a `FnMut(u64, u64)` callback `(completed_bytes,
  total_bytes)`. Existing `firehose_program_storage` delegates to it with a
  no-op callback, preserving behavior and terminal `pbr` output. Reports `0`
  after the device ACKs `<program>`, then again after each successful chunk
  write. LTBox needs this for structured, cross-platform per-partition flash
  progress in the GUI without scraping terminal progress-bar text.

- **Terminate every `pbr` progress bar with a newline** (`src/lib.rs`,
  `src/sahara.rs`). `pbr` redraws its single row with `\r` and never emits a
  trailing newline, so upstream leaves the finished 100% bar as an unterminated
  line: the next log message lands on the same row. In the GUI that also broke
  log dedup — the stdout tap flushed `<bar><our line>` as one entry while the
  in-process live sink emitted `<our line>` alone, and the two no longer
  compared equal. `firehose_program_storage_with_progress`,
  `firehose_read_storage`, and `sahara_dump_region` now call
  `pb.finish_println("")` when their transfer loop ends.

- **Reject ambiguous USB selection** (`src/usb.rs`). Enumerate every matching
  EDL candidate before opening a handle, including duplicate serial matches.
  Multiple candidates require the user to disconnect other devices. Propagate
  enumeration errors instead of panicking.
- **Fail on malformed device input (G1-09, G1-12)** (`src/sahara.rs`,
  `src/usb.rs`). Check READ64 image ranges, validate each Sahara packet's
  length once on read instead of asserting, and choose only an interface
  with both a bulk IN and a bulk OUT endpoint.
- **Bound device-chosen Sahara lengths** (`src/sahara.rs`). Upstream allocated
  whatever length the device sent and took an EXECUTE_RESP it never asked for.
  The caps follow linux-msm/qdl `src/sahara.c`: a memory-debug table of at most
  64 KiB, and an EXECUTE_RESP only after EXECUTE was sent, 1 to 512 bytes long.
  Checked here beyond that file: the table length is checked before it is
  requested, must be non-empty and whole 64-byte entries, and the response must
  name the command that was sent.
- **Match linux-msm/qdl on the EDL interface and Sahara endings**
  (`src/usb.rs`, `src/serial.rs`, `src/sahara.rs`). Accept interface
  protocol 0x13 and skip bulk endpoints whose max packet size is 0
  (nusb divides by it), as `src/usb.c` does. On Windows serial, assert DTR and RTS after raw mode, as
  `src/qud.c` does, but only warn if the driver refuses. Accept a Sahara
  RESET_RESP only after a reset was sent (we never send one), and a
  DONE_RESP only at its 12-byte length.
- **Return from a USB write without waiting for its transfer**
  (`src/usb.rs`). A write submits its data and its closing short packet or
  ZLP, then returns, as LTBox 3.3.8 did. Waiting for completion made the
  second `<program>` of one session fail on a TB321FU loader over macOS,
  every time, right after the first partition's final ACK; 3.3.8 never
  failed there. A failed transfer now surfaces at the next write or the
  next response read, and `raw_transfer` still marks the session broken.
- **Wait as long as linux-msm/qdl for slow Firehose replies** (`src/lib.rs`,
  `src/parsers.rs`, `src/types.rs`). Upstream failed on the first 10 s
  transport timeout, so a silent erase or a late final program ACK failed.
  Each operation now keeps reading through silence up to the C tool's
  deadline (`src/firehose.c`: erase, raw read and checksum 30 s, program
  final ACK 120 s, others 10 s), with the 30-minute cap always checked. A
  leading newline before `<?xml` is skipped, and on USB trailing whitespace
  in the same transfer is dropped unless the reply opens raw mode. A
  configure NAK needs only the proposed size; the proposal is sent again and
  must be ACKed, and a NAK to that resets to EDL. The post-reset log drain
  stops after 1 s or 1 MiB. Deadlines read an injectable clock so tests do
  not wait.
- **Fail clearly on the last unchecked replies** (`src/lib.rs`,
  `src/parsers.rs`, `src/sahara.rs`). A getstorageinfo NAK is an error, not
  Ok. A configure reply with an unusable size attribute resets the device to
  EDL like the other configure failures, and a failed reset is added to the
  original error instead of replacing it. XML where a Sahara packet is
  expected means a Firehose programmer is already running; say so instead of
  reporting a bogus packet length (the dead `SaharaXML` success arm is gone).

## Updating

To re-sync with upstream: re-copy `src/` + `Cargo.toml` from the desired
`qualcomm/qdlrs` revision (library crate only; skip CLI files), then
re-apply the patches above. Update the revision recorded here.

After re-syncing, compare the complete local diff against the recorded upstream
revision. Check the callback and final-response handling, USB/serial selection,
and programmer-loading support against LTBox callers; this list alone is not a
complete inventory of every local change.

Run `cargo test -p qdl --lib --locked` for the vendored unit tests (excluded
from `--workspace`), then `cargo test -p ltbox-device --locked` from the LTBox workspace, including
`firehose_faults`, `firehose_read`, and `edl::partition_flash` tests. Confirm
that preflight rejects later invalid images before any write/erase, a missing
or delayed final ACK prevents the next write, and an error stops the batch.
Do not treat the untracked standalone vendor build directory as workspace test
evidence. Real-device serial/USB checks remain a separate release check.
