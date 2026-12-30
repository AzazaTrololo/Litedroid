# Architecture

What to keep in mind when changing the code.

## Components

```
ui ──HTTP──> api ──┐
                   ├──> core ──> engine ──> Android Emulator, adb
cli ───────────────┘      │        └──> net ──> network adapters of Windows
                          ├────> images ──> Android SDK
                          └────> profiles
```

| Component | Responsible for | Knows nothing about |
|---|---|---|
| `profiles` | profile files, consistency of their fields, a profile from the answers of a real phone | the engine, disks |
| `images` | system images, a `ramdisk` with the profile, disk space | running processes |
| `engine` | the emulator process, snapshots, sensors, ADB | profiles, the API |
| `net` | Windows adapters, the router between an adapter and the engine, the proxy | phones, profiles |
| `core` | the life of a phone, ports, limits | HTTP and the terminal |
| `cli`, `api` | turning commands and requests into calls of `core` | the emulator |
| `ui` | the window | everything except `api` |

- Dependencies go only along the arrows.
- Flags, files and messages of Google's emulator appear only in `engine`. The one exception is the `ramdisk` format in `images`.
- `core` talks to the engine through a trait, so its tests run with a fake one.

Besides `crates/` there are `clients/python` (API client in one file), `profiles` (built-in models), `tools/probe` (a test app and checks of what apps see) and `tools/stage1` (early experiments and helpers the checks share).

## Data on disk

| What | Where |
|---|---|
| System images and engine | Android SDK, `%LOCALAPPDATA%\Android\Sdk`, never written to |
| Phones, snapshots, logs | `LITEDROID_DATA`, by default `%LOCALAPPDATA%\litedroid` |
| Your own models | `<data>/profiles/<id>.toml` |
| The separate engine | `<data>/engine/<build>`, from `litedroid engine install` |

A phone lives in `<data>/phones/<name>/`: `phone.json` (profile, identifiers, version, memory, port), `run.json` (process and port while it runs), `settings.json` (battery, place, network and other state), `ramdisk.img`, `emulator.log`, `avd/`. `<name>.lock` next to the folder lets one command at a time work with a phone. `run.json` goes away only when the process has really ended; a process is recognised by its number and creation time, because Windows reuses numbers.

## Life of a phone

1. **Create.** Check the profile and the disk, write `config.ini`, build a copy of `ramdisk` with the profile, boot Android for the first time. This takes minutes, so it happens here and not at the first `start`.
2. **Start.** From the snapshot if there is one that fits, otherwise a cold boot. A phone keeps its port, so scripts find it in the same place. There are 15 ports. Starts and stops wait in a line shared by all Litedroid processes; memory and disk are checked when the turn comes. A phone that does not answer is closed and booted from scratch once. Then the state from `settings.json` is sent again, because the engine does not remember it.
3. **Ready** means `sys.boot_completed` is 1 and `pm path android` answers.
4. **Stop.** `sync` inside Android, `adb emu kill`, wait for the process. Only its own process tree is ever ended by force.
5. **Restart.** The proxy is checked first; if it does not work, the phone keeps running as it was.
6. **Copy.** Disks and snapshot of a stopped phone are copied and paths inside are corrected. With `same` that is all. Otherwise the copy boots once and gets its own identifiers.

`engine::own` downloads one tested build of the Android Emulator, checks its SHA-256 and unpacks it next to the phones. A state can only be loaded by the engine that saved it, so the build is written to `phone.json`; after a change of engine the next start is a cold one.

## Making Android look like the model

**Properties.** One more cpio archive is appended to the copy of `ramdisk.img`; the kernel unpacks archives one after another. It holds `adb_debug.prop` with the fields of the profile, which `init` reads last. System partitions and the original image stay as they are.

**Hardware.** The `dress` program (`crates/litedroid-engine/dress`) is in the same archive. It lays files over `/vendor/etc`, `/product/overlay` and others: the list of features, audio, input devices, battery capacity and screen corners (a package built from `tools/looks`). Before services start it gives the sensors the names and numbers of the model.

**Storage.** `engine::disk::prepare` sets up the disks before the first boot, and the file system is stretched. A placeholder file takes the space that the computer does not have; its size is adjusted at every start.

**GPU name.** A graphics layer (`gles/layer.rs`) changes only the answer to "which GPU is this". Drawing goes straight to the driver.

**Identifiers.** Serial number, phone number, ICCID and the end of the IMSI are random and stored in `phone.json`. Android makes up the rest at its first boot. `renew` makes Android and Google services forget the old values; if it is interrupted, `phone.json` keeps the mark `renewing` and a second `renew` finishes the work.

**From a real phone.** `engine` sends one read-only script to the chosen phone, `profiles::collect` understands the answer, `core` stores the profile.

## State while running

`core` keeps the wanted state in `settings.json` and passes it to `engine` as a `Change`. It goes through the gRPC of the engine (battery, GPS, sensors, camera) or commands inside Android (`guest.rs`: network, language). Motion, battery and sensor noise need somebody who keeps sending values: a hidden process `litedroid play <name>` lives as long as the phone.

**Root.** Android does not let an app gain more rights than it was started with. So `su` has two parts in one file: a service running as root, and the `su` that an app calls, which hands its command, input and output to the service. Nothing stays on the disk of the phone. The service and all its commands are in one cgroup, so switching root off ends all of them.

**Memory.** By default phones run with `-lowram -memory 2048`. The engine keeps all memory Android has ever touched; when the computer gets tight, idle phones give the excess back to Windows (`Engine::give_back`).

## Network

**Usual.** The engine opens connections in the name of Windows. A small program inside the phone (`wake`) keeps the engine's network from falling asleep, which would delay first answers by half a second.

**Direct Wi-Fi.** Android opens its connections itself:

```
Android ──Wi-Fi frames──> engine ──TCP 127.0.0.1──> litedroid router ──> adapter litedroid N ──> Windows NAT
```

The hidden process `litedroid router` gives the phone an address, answers DNS and passes frames both ways. It has to outlive the engine. `adapter.ps1` adds and removes adapters and asks for administrator rights itself.

**Proxy.** The engine hands over the frames of both Wi-Fi and the mobile network:

```
Android ──frames──> engine ──TCP 127.0.0.1──> litedroid router ──> proxy
```

The router plays the server for each connection (`smoltcp`) and opens the same one through SOCKS5 or HTTP `CONNECT`. DNS questions leave as DNS over HTTPS through the same proxy. Other UDP is refused, home addresses are unreachable, IPv6 and `ping` get no answer. `proxy::connect` is the only place that opens a connection to the outside, so a failure means no network, not a way around the proxy. The router gets the address and password through standard input, because arguments are visible to other programs.

## Window and API

`litedroid ui` starts the API on port 7317, or any free one, and opens a WebView2 window whose page works only through that API. `core` blocks, so each request runs in its own thread. Long work shows up as `busy` on the phone and its result as an event in `/v1/events`. Frames go through a "latest only" cell, and input does not wait for output: a slow viewer never delays touches.
