# mtp-speed-test

A terminal (ratatui) benchmark for **real USB MTP throughput** between an Android phone and
your machine. It uploads a file to the phone and reads it back through the same GVfs/libmtp
path a file manager uses, so the numbers reflect what Android's "File transfer" mode actually
delivers — not a loopback, a cache, or an `adb push`.

Live progress, a rolling throughput graph, and a per-session history table with MiB/s and MB/s
side by side.

![mtp-speed-test running an upload to a Xiaomi POCO F7 Ultra](docs/screenshot.png)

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

> **MTP support needs Linux + gvfs/libmtp.** The macOS and Windows builds compile, install and
> run, but they cannot talk to a phone over MTP; they exit with a clear message. They are
> published because the release pipeline builds every platform/architecture — use the Linux
> build for actual measurements.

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

- Linux with `gvfs` and its MTP backend (`gvfs-mtp`) plus `libmtp` — both ship with
  Omarchy/Arch; on Debian/Ubuntu it is `gvfs-backends` + `libmtp9`.
- No root, no udev rules, no `adb`. Everything goes through the GVfs mount at
  `/run/user/<uid>/gvfs/mtp:host=…`.
- The phone must be unlocked with **File transfer / MTP** selected in its USB notification.

## Usage

```sh
mtp-speed-test
```

The device is discovered (and mounted with `gio mount` if it is not mounted yet) at startup.

| key   | action                                                         |
| ----- | -------------------------------------------------------------- |
| `u`   | upload test (host → phone)                                     |
| `d`   | download test (phone → host)                                   |
| `b`   | both, sequentially                                             |
| `s`   | cycle test size: 16M → 64M → 128M → 256M → 512M → 1G            |
| `k`   | keep the test file on the device after a run                   |
| `r`   | rescan / auto-mount the device                                 |
| `esc` | cancel the running transfer (removes the partial file)          |
| `?`   | help                                                           |
| `q`   | quit                                                           |

Completed transfers accumulate in the history table for the session: direction, size, wall
time, MiB/s and MB/s.

### Non-interactive

```sh
mtp-speed-test --plain                        # upload + download, 256 MiB
mtp-speed-test --plain -d upload -s 512M
mtp-speed-test --list                         # show each storage gvfs has mounted
mtp-speed-test --mount /run/user/1000/gvfs/mtp:host=Pixel_7a --plain
```

Other flags: `--folder NAME` (device folder, default `MTP_Speedtest`), `--keep`.
Exit status is `0` on success, `1` on failure, `130` when cancelled.

## What the numbers mean

- `MiB/s` = 1024×1024 bytes/s (what most tools call MB/s), `MB/s` = 10⁶ bytes/s. Both are shown.
- The payload is 1 MiB uncompressible (xorshift) chunks written with plain `write()`/`read()`
  on the FUSE mount. Uploads stream from memory and downloads are discarded to `io::sink()`,
  so the host disk never limits the result.
- Timing starts on the first chunk and stops after flush + close, i.e. it includes the MTP
  object close, which is where some phones stall.
- Rough expectations: USB 2.0 phone port ≈ 25–40 MiB/s, USB 3.x ≈ 100–250 MiB/s. MTP overhead
  plus a single-threaded `gvfsd-mtp` keeps it well below raw UMS/NVMe. The screenshot above is
  a real 27 MiB/s USB 2.0 upload.
- Larger sizes give steadier numbers; 16 MiB is mostly useful to see per-phase overhead. The
  first seconds can be faster because of buffering inside `gvfsd-mtp`.
- `both` is sequential, not concurrent: MTP is a single transactional session.

The test file is `mtp-speedtest-<size>.bin` inside `MTP_Speedtest/` on the chosen storage. It is
deleted after a run unless `--keep`/`k` is on; the folder is removed too when it ends up empty.

## Troubleshooting

1. Unlock the phone and pick **File transfer / MTP** (not "Charging only").
2. Check the cable/port — some cables are power-only.
3. Look at what gvfs sees:

   ```sh
   gio mount -li | grep -A3 -i mtp
   mtp-speed-test --list
   ```

4. The tool calls `gio mount mtp://[usb:bbb,ddd]/` itself when nothing is mounted. If a stale
   mount is in the way:

   ```sh
   gio mount -u /run/user/1000/gvfs/mtp:host=...
   ```

5. Another MTP client (an open file manager, `adb` holding the interface, Android File Transfer)
   can block the device; close it and press `r`.

## Development

```sh
cargo test        # formatting, payload generator, UI render smoke tests
cargo clippy --all-targets -- -D warnings
```

Layout: `mtp.rs` (gvfs discovery/mount/statvfs), `transfer.rs` (worker thread, events, timing),
`app.rs` (state machine), `ui.rs` (ratatui drawing), `fmt.rs` (unit formatting), `main.rs`
(CLI + event loop).

CI runs `fmt`, `clippy`, tests, and a build for all six targets on every push to `main` and on
pull requests. Releases are published **only** by pushing a `v*` tag:

```sh
git tag -a v0.1.0 -m "mtp-speed-test 0.1.0"
git push origin v0.1.0
```

The tag must match `version` in `Cargo.toml`; the release workflow rebuilds every target,
attaches the `.tar.gz`/`.zip` archives and `SHA256SUMS`, and generates the notes from the
commits since the previous tag.

## License

MIT — see [LICENSE](LICENSE).
