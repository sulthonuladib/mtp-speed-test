# mtp-speed-test

A terminal (ratatui) benchmark for **real USB transfer throughput** between an Android phone
and your machine. It moves a file to the phone and reads it back through the same path a normal
copy uses — the GVfs/libmtp MTP mount, or `adb` — so the numbers reflect what "File transfer"
or `adb push`/`adb pull` actually deliver, not a loopback or a cache.

Live progress, a rolling throughput graph, and a per-session history table with MiB/s and MB/s
side by side. Switch backend with one key.

![mtp-speed-test running an MTP upload to a Xiaomi POCO F7 Ultra](docs/screenshot.png)

## Backends

| backend | needs | how the bytes move |
| ------- | ----- | ------------------ |
| `mtp`   | phone unlocked with **File transfer / MTP**, `gvfs-mtp` + `libmtp` | `write()`/`read()` on the gvfs FUSE mount |
| `adb`   | **USB debugging** enabled and authorised, `adb` in `PATH` | `adb shell cat > file` / `adb exec-out cat file` |

MTP is the default. If no MTP device shows up, the interactive UI falls back to adb
automatically; press `a` any time to switch. The adb backend streams the payload through the
adb transport, so it also reports what `adb push`/`pull` would get — often different from MTP,
because it skips the MTP object/session overhead.

## Install

### Linux and macOS

```sh
curl -fsSL https://raw.githubusercontent.com/sulthonuladib/mtp-speed-test/main/install.sh | sh
```

The binary is installed to `~/.local/bin` by default. The script verifies the release checksum
when `SHA256SUMS` is available, then tells you exactly how to add the directory to your `PATH`
if it is not there yet (bash, zsh and fish snippets), or how to run the binary right away.

```sh
# custom location / pinned version
curl -fsSL https://raw.githubusercontent.com/sulthonuladib/mtp-speed-test/main/install.sh \
  | sh -s -- --dir ~/bin --version v0.1.0
```

### Windows (PowerShell 5.1+ or 7+)

```powershell
irm https://raw.githubusercontent.com/sulthonuladib/mtp-speed-test/main/install.ps1 | iex
```

Installs to `%LOCALAPPDATA%\Programs\mtp-speed-test\bin`, adds that directory to your user
`PATH`, and prints the manual `SetEnvironmentVariable` command in case the update did not take
effect. Pin a version with `$env:MTP_SPEED_TEST_VERSION = 'v0.1.0'` before running the one-liner.

> **MTP and adb both need Linux.** The macOS and Windows builds compile, install and run, but
> they cannot reach a phone over MTP/adb; they exit with a clear message. They are published
> because the release pipeline builds every platform/architecture — use the Linux build for
> actual measurements.

### Prebuilt binaries

Every release publishes these assets plus a `SHA256SUMS` file:

| OS      | Architecture | Rust target                  | Archive  |
| ------- | ------------ | ---------------------------- | -------- |
| Linux   | x86_64       | `x86_64-unknown-linux-musl`  | `.tar.gz` (static) |
| Linux   | arm64        | `aarch64-unknown-linux-musl` | `.tar.gz` (static) |
| macOS   | Intel        | `x86_64-apple-darwin`        | `.tar.gz` |
| macOS   | Apple Silicon| `aarch64-apple-darwin`       | `.tar.gz` |
| Windows | x64          | `x86_64-pc-windows-msvc`     | `.zip`   |
| Windows | arm64        | `aarch64-pc-windows-msvc`    | `.zip`   |

### Build from source

```sh
git clone https://github.com/sulthonuladib/mtp-speed-test
cd mtp-speed-test
cargo build --release
install -Dm755 target/release/mtp-speed-test ~/.local/bin/mtp-speed-test
```

Requires Rust 1.88+.

## Requirements

- Linux with `gvfs` and its MTP backend (`gvfs-mtp`) plus `libmtp` for the MTP backend — both
  ship with Omarchy/Arch; on Debian/Ubuntu it is `gvfs-backends` + `libmtp9`.
- `adb` (Android platform-tools) for the adb backend — `android-tools` on Arch.
- No root and no udev rules. MTP uses the GVfs mount at
  `/run/user/<uid>/gvfs/mtp:host=…`; adb uses the adb server.
- The phone must be unlocked. For MTP pick **File transfer / MTP**; for adb enable
  **USB debugging** and accept the "Allow USB debugging" prompt.

## Usage

```sh
mtp-speed-test                 # MTP when available, otherwise adb
mtp-speed-test --backend adb   # force adb
```

Devices are discovered at startup (an MTP mount is created with `gio mount` if needed).

| key   | action                                                         |
| ----- | -------------------------------------------------------------- |
| `u`   | upload test (host → phone)                                     |
| `d`   | download test (phone → host)                                   |
| `b`   | both, sequentially                                             |
| `a`   | switch backend: MTP ↔ adb                                      |
| `s`   | cycle test size: 16M → 64M → 128M → 256M → 512M → 1G            |
| `k`   | keep the test file on the device after a run                   |
| `r`   | rescan / auto-mount the device                                 |
| `esc` | cancel the running transfer (removes the partial file)          |
| `?`   | help                                                           |
| `q`   | quit                                                           |

Completed transfers accumulate in the history table for the session: direction, backend, size,
wall time, MiB/s and MB/s.

### Non-interactive

```sh
mtp-speed-test --plain                          # upload + download, 256 MiB
mtp-speed-test --plain --backend adb -d upload -s 512M
mtp-speed-test --list                           # MTP storages and adb devices
mtp-speed-test --backend adb --adb-serial a17469c8 --adb-path /sdcard/Download
mtp-speed-test --mount /run/user/1000/gvfs/mtp:host=Pixel_7a --plain
```

Other flags: `--backend mtp|adb`, `--adb-serial <SERIAL>`, `--adb-path <DIR>` (default
`/sdcard`), `--folder NAME` (test folder, default `MTP_Speedtest`), `--keep`.
Exit status is `0` on success, `1` on failure, `130` when cancelled.

## What the numbers mean

- `MiB/s` = 1024×1024 bytes/s (what most tools call MB/s), `MB/s` = 10⁶ bytes/s. Both are shown.
- The payload is 1 MiB uncompressible (xorshift) chunks generated in memory. Nothing is written
  to the host disk: MTP uploads stream into the FUSE mount, adb uploads into `adb shell cat`,
  and every download is discarded to `io::sink()`.
- Timing starts on the first chunk and stops after the data is flushed:
  - MTP: after `flush`/`close` of the FUSE file, which includes the MTP object close (where some
    phones stall).
  - adb: after `adb shell cat` exits, i.e. after adbd closed the remote file.
- Rough expectations: USB 2.0 phone port ≈ 25–40 MiB/s, USB 3.x ≈ 100–250 MiB/s. MTP overhead
  plus a single-threaded `gvfsd-mtp` keeps it well below raw UMS/NVMe; adb usually edges out
  MTP on the same cable. The screenshot above is a real 27 MiB/s USB 2.0 MTP upload.
- Larger sizes give steadier numbers; 16 MiB is mostly useful to see per-phase overhead. The
  first seconds can be faster because of buffering inside `gvfsd-mtp`/adbd.
- `both` is sequential, not concurrent: MTP is a single transactional session and adb commands
  are serialised.

Test files are `mtp-speedtest-<size>.bin` inside `MTP_Speedtest/` on the chosen storage, i.e.

- MTP: `<storage>/MTP_Speedtest/mtp-speedtest-256M.bin`
- adb: `<serial>:<adb-path>/MTP_Speedtest/mtp-speedtest-256M.bin`

They are deleted after a run unless `--keep`/`k` is on; the folder is removed too when it ends
up empty.

## Troubleshooting

1. Unlock the phone. Pick **File transfer / MTP** for the MTP backend, or enable **USB
   debugging** for the adb backend.
2. Check the cable/port — some cables are power-only.
3. Look at what the tools see:

   ```sh
   gio mount -li | grep -A3 -i mtp
   adb devices -l
   mtp-speed-test --list
   ```

4. MTP: the tool calls `gio mount mtp://[usb:bbb,ddd]/` itself when nothing is mounted. If a
   stale mount is in the way:

   ```sh
   gio mount -u /run/user/1000/gvfs/mtp:host=...
   ```

5. adb: `unauthorized` means the phone has not accepted the debugging prompt yet;
   `offline` usually needs a cable replug or `adb kill-server`. If multiple devices are
   attached, pass `--adb-serial`.
6. Another client (an open file manager, Android File Transfer, `adb` holding the interface)
   can block MTP; close it and press `r`.

## Development

```sh
cargo test        # formatting, adb parsing, payload generator, UI render smoke tests
cargo clippy --all-targets -- -D warnings
```

Layout: `mtp.rs` (gvfs discovery/mount/statvfs), `adb.rs` (adb discovery/shell helpers),
`transfer.rs` (worker thread, backends, events, timing), `app.rs` (state machine), `ui.rs`
(ratatui drawing), `fmt.rs` (unit formatting), `main.rs` (CLI + event loop).

CI runs `fmt`, `clippy`, tests, and a build for all six targets on every push to `main` and on
pull requests. Releases are published **only** by pushing a `v*` tag:

```sh
git tag -a v0.2.0 -m "mtp-speed-test 0.2.0"
git push origin v0.2.0
```

The tag must match `version` in `Cargo.toml`; the release workflow rebuilds every target,
attaches the `.tar.gz`/`.zip` archives and `SHA256SUMS`, and generates the notes from the
commits since the previous tag.

## License

MIT — see [LICENSE](LICENSE).
