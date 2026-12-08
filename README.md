# HomeSync

**English** · [Español](README.es.md)

**Your private cloud, at home.** HomeSync syncs folders between your Macs, your
drives and your NAS without going through any cloud. Before it touches
anything it shows you what it is going to do, and it is designed so that
nothing gets lost.

**Website:** [luisnian.github.io/HomeSync](https://luisnian.github.io/HomeSync/en/)

> The app interface is currently in Spanish. An English interface is planned.

![HomeSync on a MacBook, managing the backups of a Mac mini](site/img/inicio.jpg)

## What it does

- **Two-way sync** (two mirrored folders) **or one-way copy** (the source is
  never modified).
- **Dry run before enabling.** Every new task starts paused and shows what
  will be copied, what is already equal and what will be deleted.
- **Versions.** Deleted or replaced files are kept for as many days as you
  choose and restored in one click.
- **Lossless conflicts.** If a file changes on both sides, both versions are
  kept and you choose later.
- **Mass-deletion guard.** If many files disappear at once (an unmounted drive,
  a folder emptied by mistake), the deletion is held and you are notified.
- **Protected volumes.** Drives such as Time Machine disks can only be the
  source of a copy: HomeSync never writes to them.
- **Consistent copy** for backups: it only copies once the source has been
  calm for a while, and repeats if it changes while copying.
- **Several Macs.** A Mac acting as a server (e.g. a Mac mini) runs only the
  service and is set up from the app on another Mac, over SSH.
- **In the background.** The service syncs with the app closed and at login;
  the app lives in the menu bar and only notifies you when needed.
- **Crash-safe.** An operation journal completes or undoes, at startup,
  anything left half done.
- **External drives and NAS (SMB).** If a volume is missing, it waits and retries.
- **No cloud.** No accounts or external servers: your data never leaves your network.

| | |
|---|---|
| ![Sync detail](site/img/tarea.jpg) | ![Assistant to create a sync](site/img/asistente.jpg) |

## Requirements

- **App:** macOS 14 or later (Liquid Glass look on macOS 26).
- **Service without the app** (server Mac): macOS 12 or later, Intel or Apple Silicon.
- **To build:** Xcode or the Command Line Tools (Swift 5.9 or later) and
  [Rust](https://rustup.rs) 1.89 or later.

## Installation

**Download:** get `HomeSync-<version>-universal.dmg` from the
[latest release](https://github.com/luisnian/HomeSync/releases/latest), open
it and drag HomeSync to Applications. The app is not notarized by Apple, so
the first time macOS blocks it: go to System Settings › Privacy & Security and
click **Open Anyway**.

**From source:** on your Mac,

```bash
git clone https://github.com/luisnian/HomeSync.git
cd HomeSync
./scripts/build-app.sh --install
```

The script builds the engine and the app, tests the app against a real
service in temporary folders, signs it (with your "Apple Development"
certificate if you have one, ad hoc otherwise) and installs it in
`/Applications`. Details (in Spanish): [docs/operations/app.md](docs/operations/app.md).

Once open, turn on **Ajustes › Segundo plano** (Settings › Background) so it
syncs with the app closed (macOS asks you to approve it in Login Items).

To build the DMG yourself: `./scripts/build-dmg.sh`.

### A server Mac without the app

For a Mac mini or another Mac that only acts as a server, see
[docs/operations/mac-mini.md](docs/operations/mac-mini.md). In short: run
`./scripts/build-mini.sh`, copy the package to the server, run `install.sh`
there and add the computer in **Ajustes › Equipos** (Settings › Computers).

## How to use it

1. **New sync:** name, source folder, destination folder, direction and
   protection (what to do with deleted files, exclusions, consistent copy).
2. **Review the dry run.** The task is paused: nothing has been copied.
3. **Enable it.** From then on it watches for changes (FSEvents) and checks
   everything every few minutes (for changes made directly on a NAS).

Conflicts, versions and history are in each task's detail view; notifications
arrive as macOS notifications.

### From the terminal

The app includes the CLI (`HomeSync.app/Contents/MacOS/homesync-cli`), which
talks to the same service:

```bash
homesync task add --name Photos --a ~/Photos --b /Volumes/NAS/Photos --label-a MacBook --label-b NAS
homesync plan Photos           # dry run: writes nothing
homesync resume Photos         # enable
homesync history Photos
homesync versions Photos
homesync conflicts Photos
homesync protect add /Volumes/TimeMachine
homesync rpc system.status     # any method of the local API
```

`task add` options: `--mode one-way|two-way`,
`--delete-policy versions|keep|permanent`, `--retention-days N`,
`--exclude PATTERN` (repeatable), `--quiet-secs N` (consistent copy),
`--guard-percent N` and `--guard-max N` (deletion guard).

## Safety principles

- Nothing is copied without a prior dry run: new tasks start paused.
- One-way copies never write to the source (not even an internal folder).
- What was never synced is left alone: on the first pass, anything that only
  exists at the destination stays as it is.
- Every copy is written aside and moved into place atomically; if the file
  changed in the meantime, it is not overwritten.
- A root that suddenly looks empty (an unmounted drive) is not taken as
  "delete everything".
- Protected volumes are checked when the task is created and before every cycle.

## Architecture

A Rust engine and a SwiftUI app that talks to it through a local JSON-RPC API
over a Unix socket ([protocol, in Spanish](docs/protocol.md)). Reconciliation
is three-way (previous state, side A, side B) and is a pure function, tested
exhaustively and with property-based tests.

```
engine/
  crates/hs-core       Domain types (NFC paths, metadata, tasks, protected paths)
  crates/hs-reconcile  Three-way reconciliation (pure function)
  crates/hs-scan       Parallel scanning, exclusions, name collisions
  crates/hs-fs         Atomic copy, versions, BLAKE3 hashing, never leaving the root
  crates/hs-volumes    Root markers and volume availability
  crates/hs-store      SQLite (WAL): tasks, base, operation journal, history, notices
  crates/hs-exec       Task creation, sync cycle, consistent copy
  crates/hs-watch      Change watching (FSEvents on macOS)
  crates/hs-service    Service: all tasks, supervision and retries
  crates/hs-ipc        Local JSON-RPC API over a Unix socket
  bin/homesyncd        Resident service (macOS agent)
  bin/homesync         CLI
app/
  Sources/HomeSync     SwiftUI app (menu bar, assistant, remote computers)
  Sources/HomeSyncKit  API client, models, SSH tunnel
  Sources/HomeSyncKitCheck  App tests against a real service
scripts/               Build the app and the server package, real-world tests
site/                  Website (GitHub Pages)
docs/                  Protocol, architecture decisions and operations (in Spanish)
```

## Tests

```bash
cd engine
cargo test                                   # the whole engine
HOMESYNC_PROPTEST_CASES=3000 cargo test -p hs-exec --test props --release
cd ../app && swift run -c release HomeSyncKitCheck   # app against a real service
./scripts/prueba-tunel.sh                    # remote computers (own sshd on 127.0.0.1)
```

All of them work in temporary folders with their own database: they do not
touch your folders or your configuration.

## Status

A personal project in daily use on a MacBook and a Mac mini with external
drives and network shares. Phases 1 to 4 (engine, app, service and
notifications) are done; phase 5 (several Macs) is in real-world testing.

## License

[MIT](LICENSE) © 2026 Luis Nieto.

---

HomeSync is not affiliated with or endorsed by Apple. Mac, macOS and Time
Machine are trademarks of Apple Inc.
