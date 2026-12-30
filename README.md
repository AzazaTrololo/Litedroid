<div align="center">

# Litedroid

**Many Android 17 phones on one Windows PC, for app testing and automation.**

A small Rust shell around Google's official Android Emulator:
a window, a command line and a local HTTP API. No Android Studio, no ads, no background services.

[![CI](https://github.com/AzazaTrololo/Litedroid/actions/workflows/ci.yml/badge.svg)](https://github.com/AzazaTrololo/Litedroid/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/AzazaTrololo/Litedroid)](https://github.com/AzazaTrololo/Litedroid/releases/latest)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D6)

[Download](https://github.com/AzazaTrololo/Litedroid/releases/latest) · [Quick start](#quick-start) · [Command line](#command-line) · [HTTP API](docs/api.md) · [Architecture](docs/architecture.md)

<img src="docs/images/phone.png" alt="Litedroid window with a running Android 17 phone" width="900">

</div>

> [!NOTE]
> Version 0.1 is early. The window speaks English, Ukrainian and Russian; the command line, the API and the documentation are in English.

## Why Litedroid

- **Phones, not just emulators.** Each phone follows a device profile: model, screen, cutout, sensors, battery, storage and GPU name match what an app would see on that model. Three profiles are built in, and you can [read one from your own phone](#device-profiles) over USB.
- **Quick to come back.** A phone resumes from its saved state in about 3 seconds. Creating a new one takes about 3 minutes.
- **Made for several at once.** Batch start, stop and install, a start queue, copies with their own identifiers, and a clear refusal when memory or disk runs out.
- **Everything is scriptable.** Whatever the window does is also available [from the command line](#command-line), [over HTTP and WebSocket](docs/api.md), and through a [one-file Python client](clients/python/litedroid.py).
- **State you can change live.** GPS points and GPX routes, battery, Wi-Fi/5G/LTE/3G, motion, rotation, camera picture, language and time zone.
- **A proxy per phone.** SOCKS5 or HTTP for all TCP traffic and DNS. If the proxy dies, the phone loses its network; it does not fall back to your own address.
- **Root when you need it.** `su` for apps can be switched on and off while the phone runs.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/images/overview.png" alt="Overview of all phones"><br><sub><b>Overview.</b> State, network and load of every phone, as cards or a table.</sub></td>
    <td width="50%"><img src="docs/images/create.png" alt="Creating a phone"><br><sub><b>New phone.</b> Model, Android version, cores, number and proxy.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/images/network.png" alt="Network tab with a proxy"><br><sub><b>Network.</b> Connection type and proxy of one phone.</sub></td>
    <td width="50%"><img src="docs/images/models.png" alt="Device models"><br><sub><b>Models.</b> Built-in profiles and those read from real phones.</sub></td>
  </tr>
</table>

<sub>Real phones with Android 17, running in Litedroid. The numbers and the proxy address are made up.</sub>

## Requirements

- Windows 10 or 11 with **Windows Hypervisor Platform** switched on. Litedroid has been tested on Windows 10 only so far.
- Android SDK with `emulator` 37.3.10 or newer, `platform-tools` and a system image.
- WebView2 for the window. Windows usually has it already.
- About 2 GB of free memory per running phone, and 3–4 GB of disk per phone to begin with.

## Quick start

**1. Install the Android parts.** With the [command-line tools](https://developer.android.com/studio#command-line-tools-only) from Google, or through the SDK Manager of Android Studio:

```powershell
sdkmanager "emulator" "platform-tools" "system-images;android-37.2;google_apis;x86_64"
```

Litedroid looks for the SDK in `ANDROID_HOME`, then in `%LOCALAPPDATA%\Android\Sdk`. Check virtualization with `emulator -accel-check`.

**2. Get Litedroid.** Download the zip from [Releases](https://github.com/AzazaTrololo/Litedroid/releases/latest) and unpack it anywhere. The program is not signed, so Windows SmartScreen may warn about it. You can also [build it yourself](#build-from-source).

**3. Open the window** by double-clicking `litedroid.cmd`, or stay in PowerShell:

```powershell
.\litedroid create work        # a Pixel 8 with Android 17, about 3 minutes
.\litedroid start work         # with a window, about 3 seconds
.\litedroid install work app.apk
.\litedroid stop work          # saves the state and closes
```

**4. For long sessions, add the newer engine.** With the engine from the SDK a phone became about three times slower after 40 minutes of work in our tests; with this one it did not. It is a 432 MB download and does not change your SDK.

```powershell
.\litedroid engine install
```

The window follows the language of Windows. Choose another one at the top left: English, Українська or Русский.

## Command line

```powershell
.\litedroid list
.\litedroid create s24 --profile galaxy-s24 --cores 4
.\litedroid start work --headless         # without a window
.\litedroid shell work -- getprop ro.product.model
.\litedroid restart work --cold           # boot Android from scratch
.\litedroid copy work work-2              # same apps, its own identifiers
.\litedroid copy work twin --same         # exact copy, a few seconds
.\litedroid renew work                    # new identifiers, apps and files stay
.\litedroid reset work                    # erase everything
.\litedroid delete work
```

Put `--json` before the command for output that scripts can read: `.\litedroid --json list`.

<details>
<summary><b>Changing the state of a phone</b></summary>

```powershell
.\litedroid gps work --point 50.4501,30.5234
.\litedroid gps work --route walk.gpx --speed 5 --repeat
.\litedroid battery work --level 15       # --auto: it drains and charges by itself again
.\litedroid network work --type lte       # wifi, 5g, lte, 3g, none
.\litedroid motion work --mode walk       # still, hand, walk
.\litedroid rotate work --to landscape    # portrait, reverse-portrait, reverse-landscape
.\litedroid camera work --picture qr.png  # a picture or a video instead of the camera
.\litedroid locale work --language uk-UA --timezone Europe/Kyiv
```

The state is kept after a restart.

</details>

<details>
<summary><b>Proxy</b></summary>

```powershell
.\litedroid proxy work socks5://user:password@host:port   # from the next start
.\litedroid proxy work                    # check it: address and place that sites see
.\litedroid proxy work full               # Google apps may download freely; saving: the default
.\litedroid proxy work off                # keep it for later; on: use it again
.\litedroid proxy work forget
.\litedroid restart work                  # apply to a running phone
```

Language, time zone and GPS follow the place of the proxy unless you pass `--no-follow`. Write `-` instead of the address to pass it through standard input, so the password stays out of the shell history. UDP and `ping` do not go through, so calls inside apps may not work.

</details>

<details>
<summary><b>Direct Wi-Fi</b></summary>

Normally the emulator opens connections on behalf of the phone, so servers see the network stack of Windows. In direct mode Android opens them itself.

```powershell
.\litedroid adapters install              # once; Windows asks for administrator rights
.\litedroid direct work off               # from the next start; on: switch it on
.\litedroid adapters remove
```

This downloads the signed `tap-windows6` driver of OpenVPN and adds network adapters named `litedroid N` and an address translation rule to Windows. Each running phone needs its own adapter, up to 15.

</details>

<details>
<summary><b>Root for apps</b></summary>

```powershell
.\litedroid start work --root
.\litedroid root work off                 # on: switch it on, no restart needed
```

While root is on, **any** app in that phone gets it without a question, so keep unknown apps out. This is not Magisk: there are no modules, and root is not hidden from apps.

</details>

## Device profiles

Built in: `pixel8`, `galaxy-s24` and `redmi-note-15-5g`. Profiles are plain [TOML files](profiles), and `--profile my-phone.toml` accepts your own.

To read one from a real phone, enable USB debugging, connect it and run:

```powershell
.\litedroid devices
.\litedroid collect
```

Only the description of the model is read. Accounts, apps, IMEI and phone numbers are not, and nothing is installed on the phone.

## Automation

```python
from litedroid import Litedroid

lite = Litedroid()                       # finds the address and the token itself
phone = lite.create("work", start=True)
phone.install("app.apk")
phone.tap(540, 1200)
phone.screenshot("screen.png")
phone.stop()
```

The API runs while the window is open, or with `.\litedroid serve`. It listens on `127.0.0.1` only and needs a token. All requests, live frames and input are described in [docs/api.md](docs/api.md).

## How many phones fit

Six phones at once were tested on a PC with 16 threads and 32 GB of memory. With all six busy, apps opened about 2.5 times slower than with one. Idle phones give unused memory back to Windows when it gets tight. Two cores per phone is the default; four open apps about a third faster while one to three phones run, and stop helping at five or more.

## What it does not do

- It does not bypass Play Integrity, hardware attestation or anti-fraud checks, and does not try to.
- Phone numbers are only shown to apps. No real calls or SMS arrive.
- Windows only. Linux and macOS are not supported by this repository.

Use profiles, identifiers and proxies for apps and services you are allowed to test. You are responsible for following their terms and the law.

## Build from source

You need [Rust](https://rustup.rs) and Visual Studio 2022 with the C++ workload.

```powershell
git clone https://github.com/AzazaTrololo/Litedroid.git
cd Litedroid
.\litedroid.cmd                # builds on the first run, then opens the window
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the checks to run before a pull request.

## License

[Apache-2.0](LICENSE). Third-party parts are listed in [NOTICE](NOTICE).

Litedroid is an independent project and is not affiliated with Google, Samsung or Xiaomi. Android and Pixel are trademarks of Google LLC. The Android Emulator and system images are not included; you get them from Google under its own terms.
