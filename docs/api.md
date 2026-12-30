# Local API

Everything the command line can do is available over HTTP. The server listens on `127.0.0.1` only.

```powershell
.\litedroid serve --port 7317      # runs until Ctrl+C
```

The window starts the same server, so while it is open no separate `serve` is needed. If port 7317 is taken, the window uses any free one and shows it in its "API" section.

## Python

The easy way is the client, one file without dependencies: [`clients/python/litedroid.py`](../clients/python/litedroid.py).

```python
from litedroid import Litedroid

lite = Litedroid()                              # finds the address and the token itself
phone = lite.create("work", start=True)         # 2-3 minutes
phone.install("app.apk")
phone.tap(540, 1200)
phone.screenshot("screen.png")
phone.stop()

copies = [phone.copy(f"work-{n}") for n in (2, 3)]   # with the app inside, 1-2 minutes each
twin = phone.copy("work-twin", same=True)            # a few seconds, but the same identifiers
lite.start_many(copies)
lite.stop_many(copies)
lite.delete_many(copies)
```

Every failure is a `LitedroidError` that says why.

## Access

The token is in the file `api-token` in the data folder (`%LOCALAPPDATA%\litedroid`, or `LITEDROID_DATA`) and is created at the first run. Every request carries `Authorization: Bearer <token>`. Whoever knows the token controls the phones, so keep it out of logs and links. To change it, delete the file and restart the server. If you move the data folder out of your Windows profile, other accounts of the computer can usually read it.

```python
import json, os, urllib.request
token = open(os.path.expandvars(r"%LOCALAPPDATA%\litedroid\api-token")).read().strip()
request = urllib.request.Request("http://127.0.0.1:7317/v1/phones", headers={"Authorization": "Bearer " + token})
print(json.load(urllib.request.urlopen(request)))
```

## Requests

Answers are JSON. An error is `{"error": "text"}`.

| Code | When |
|---|---|
| 400 | wrong request, or Android refused to do it |
| 401 | no token, or a wrong one |
| 404 | no such phone, model or request |
| 409 | the state is in the way: busy, already running, switched off, not enough memory or disk, no Android image |
| 500 | internal error |
| 502 | the proxy does not work |

`...` stands for `/v1/phones/{name}`. ⏳ marks [long work](#long-work).

| Request | Body | Answer |
|---|---|---|
| `GET /v1/profiles` | | `[{"id","manufacturer","model","android":[..],"width","height","own"}]`; `own`: added by you |
| `POST /v1/profiles` | a TOML profile, up to 1 MB | the profile as in the list; replaces your own one with the same `id`, but not a built-in one (409) |
| `GET /v1/profiles/{id}` | | the TOML file, `text/plain` |
| `DELETE /v1/profiles/{id}` | | `{"id"}`; only your own; phones made from it do not change |
| `GET /v1/devices` | | real phones connected to the computer: `[{"serial","model","state"}]` |
| `POST /v1/devices/{serial}/collect` | | read the model of that phone; answers with the profile |
| `GET /v1/images` | | `[{"android":17,"installed":true}]` |
| `GET /v1/host` | | free memory and disk, load of each phone, adapters |
| `POST /v1/adapters` | `{"add":true}` | add network adapters: up to 8, then 4 at a time, up to 15. Answers 202 at once, Windows asks for rights. With `false` the window stops offering it |
| `POST /v1/proxy/check` | `{"proxy"}` | `{"ip","changing","place":{"country","city","timezone","latitude","longitude"},"dns","language"}`, about 3 s |
| `GET /v1/events?after=17` | | what was done after event 17 |
| `GET /v1/phones` | | all phones |
| `POST /v1/phones` ⏳ | `{"name","profile":"pixel8","android":17,"ram_mb":2048,"cores":2,"number":"+12025550123","proxy":"socks5://user:pass@host:1080","save_traffic":true}`; all but `name` and `profile` are optional; `cores` from 2 to 8 | the phone and `warnings`; 2-4 minutes |
| `GET ...` | | one phone |
| `DELETE ...` ⏳ | | `{"name"}` |
| `POST .../copy` ⏳ | `{"name":"new name","same":false}` | the new phone and `warnings`; 1-2 minutes, a few seconds with `same` |
| `POST .../start` ⏳ | `{"headless":true,"cold":false,"root":true,"direct":true}`, all optional; without `root` and `direct` they stay as they were | `{"port","recovered","warnings":[..],"exit"}`; `exit` as in `proxy/check`, `null` without a proxy |
| `POST .../stop` ⏳ | | `{"stopped":true}` |
| `POST .../restart` ⏳ | as `start` | as `start`; a phone that is off just starts. If the proxy does not work: 502, and the phone keeps running as it was |
| `POST .../reset` ⏳ | | the phone and `warnings`; erases everything in it |
| `POST .../renew` ⏳ | | the phone with new identifiers and `warnings`; 1-2 minutes |
| `PATCH .../settings` | any [settings](#settings) | `{"applied":true,"settings":{..}}`; `applied:false` if it waits for the next start |
| `PUT .../route?speed=5&repeat=true` | a GPX file up to 64 MB, speed in km/h | `{"applied","seconds"}` |
| `PUT .../camera?name=qr.png` | a picture or video, the kind follows the extension | `{"applied"}` |
| `DELETE .../camera` | | `{"applied"}` |
| `POST .../install` | bytes of an APK | `{"installed":true}` |
| `POST .../shell` | `{"command"}` | `{"code","output"}` |
| `POST .../input` | one action, as in [`live`](#screen-and-input-live) | `{}` |
| `GET .../screen.png?size=320` | | a screenshot; `size` from 64 to 4096 limits the longer side, full size without it |
| `GET .../log` | | `{"log"}`, the end of the engine log |
| `GET .../live?size=960` | WebSocket | frames and input |

### A phone

`{"name","model","android","ram_mb","cores","width","height","state","port"?,"busy"?,"identity","settings":{..},"online"}`

- `state`: `stopped`, `starting`, `running`, `exited` (closed by itself), `unready` (preparation not finished), `damaged`.
- `busy`: the long work this server is doing with it, for example `saving the state`. A second one gets 409. A phone being copied says `being copied`: leave it alone, though another copy may be started.
- `online`: `{"way","outdated","battery"}`, `null` when off. `way` is `windows`, `direct` or `proxy`. `outdated:true`: network settings have changed since and wait for a `restart`. `battery` is `{level, charging}` right now.
- `identity`: `{"serial","number","iccid","subscriber"}`.

### Settings

| Setting | Value |
|---|---|
| `battery` | `{level, charging}`, or `"auto"`: drains and charges by itself, the usual state |
| `place` | `{latitude, longitude, altitude, speed, bearing}`, m/s and degrees; a new place stops the route |
| `network` | `wifi`, `5g`, `lte`, `3g`, `none` |
| `motion` | `still`, `hand`, `walk` |
| `turn` | `portrait`, `landscape`, `reverse-portrait`, `reverse-landscape` |
| `language`, `timezone` | for example `uk-UA`, `Europe/Kyiv` |
| `root`, `direct` | `true`, `false` |
| `proxy` | address; an empty string removes it |
| `follow_proxy`, `use_proxy`, `save_traffic` | `true`, `false`, see [Proxy](#proxy) |

All fields are checked first, and an error in any of them changes nothing. If Android itself refuses, the error says what has already changed.

### Copies and identifiers

A copy gets the same apps, files, accounts and settings. The original must be off (409 otherwise) and is needed only for the first seconds, until its `busy` disappears. With `"same":true` the copy continues exactly where the original stopped, but apps cannot tell the two apart.

`create`, `reset`, `copy` and `renew` change `ANDROID_ID` of every app, the advertising ID, the Widevine ID, the registration with Google services, serial number, phone number (unless it was given), ICCID and IMSI. IMEI and the Bluetooth and Ethernet addresses are fixed in the engine and do not change; Android does not show them to ordinary apps. What an app wrote into its own files stays. If `renew` is interrupted, `start` warns about it, and another `renew` finishes the work.

### Models from real phones

`state` of a connected phone is `ready`, `unauthorized` (its screen asks about debugging) or `offline`. Emulators are not listed. Only the description of the model is read, and nothing changes on the phone. If such a model is built in, `-own` is added to the `id`. Reading a model again replaces its file, so keep your edits under another `id`. A phone may be created with a newer Android than the model ever got (with a warning), but not with an older one (400).

### Root

With `"root":true` any app in the phone gets full rights through `su` without a question; `false` removes `su` and ends everything started through it. It works at once and is remembered. Supported: `su`, `su -c command`, `su 0 command`, commands through standard input, exit codes. `.../shell` does not need this setting: `su 0 command` always works there.

### Direct Wi-Fi

With `"direct":true` Android opens its connections itself instead of Windows. It takes effect at the next start, which boots Android from scratch, about 30 s. Every running phone needs its own adapter in Windows. If none is free, the phone starts through Windows and says so in `warnings`; if there are no adapters at all, asking for `direct` gives 409.

### Proxy

`"proxy":"socks5://user:pass@host:port"` (also `http://...` and `host:port:user:pass`) covers Wi-Fi and the mobile network. It takes effect at the next start and goes before `direct`. UDP and `ping` do not pass.

- Every start checks the proxy first. If it does not work, the phone does not start: 502. A badly written address gives 400.
- `"use_proxy":false` starts without it but keeps it in `settings.spare_proxy`; `true` brings it back.
- With `"follow_proxy":true`, the default, language, time zone and place come from the address of the proxy at every start and cannot be changed by hand (409). Your own values come back without it. If the place cannot be found, the start is refused with 409.
- With `"save_traffic":true`, the default, apps see Wi-Fi as metered and Google apps do not download in the background. `false` lets them download as they like, also through the proxy.
- `settings.proxy` is `{"address","follow","saving","exit"}`. **The address includes the password.** `exit` is the result of the last start; `changing:true` means that the proxy changes its address between connections.
- The computer (`10.0.2.2`) cannot be reached through the proxy or with direct Wi-Fi. For your own server use `adb -s emulator-<port> reverse tcp:8080 tcp:8080`.

## Long work

Requests with ⏳ answer when everything is done. With `?wait=false` they answer at once with 202 and `{"accepted":true}`. What is clear immediately (bad or taken name, no such phone, busy) is still an ordinary error; the result appears among the events.

`GET /v1/events` gives the last 200 events:

```json
{"last": 18, "events": [
  {"id": 17, "time": 1798190000, "phone": "work", "action": "start", "ok": true, "seconds": 2.4,
   "answer": {"port": 5556, "recovered": false, "warnings": []}},
  {"id": 18, "time": 1798190050, "phone": "work-2", "action": "create", "ok": false, "seconds": 0.1,
   "error": "not enough resources: ..."}]}
```

- Commands given to `litedroid` in a terminal do not appear here.
- An event appears before `busy` disappears from the phone.
- Numbers start again when the server restarts; then `last` is less than your `after`.

At most three phones are prepared at once (`create`, `reset`, `renew`, `copy` without `same`); the others show `busy: "waiting for its turn"`. Starts and stops also go in order: two at a time on a computer with 16 threads or more, otherwise one. The window and the command line share this line.

`GET /v1/host`:

```json
{"free_ram_mb": 18200, "total_ram_mb": 31900, "free_disk_mb": 143000, "adapters": 8, "adapters_next": 12,
 "adapters_work": null, "adapters_error": null, "adapters_offer": false, "own_engine": true,
 "phones": {"work": {"cores": 0.21, "ram_mb": 1650, "disk_mb": 2310},
            "work-2": {"cores": null, "ram_mb": null, "disk_mb": 2290}}}
```

`cores` is how many cores the phone used since the last question, `null` if it is off or this is the first one. `adapters_next` is how many adapters there will be after `POST /v1/adapters`, `null` if no more are needed. `adapters_work` is `waiting` while phones are in the way, then `adding`. `own_engine`: the separate engine is installed.

## Screen and input: `live`

A WebSocket. Browsers cannot send their own headers here, so the token is the second subprotocol: `new WebSocket(url, ["litedroid", token])`. `size` limits the longer side of a frame, from 160 to 4096; 960 is enough for a window.

**From the server**

- Binary: a frame. The first 8 bytes are width and height (u16, little-endian), rotation 0–3 (u8) and three zeros. Then RGB pixels, 3 bytes each, rows from top to bottom. The first frame comes at once, others only when the screen changes. A slow client skips frames.
- Text: `{"error":"..."}`.

**From the client**, JSON text

- `{"touch":{"x":540,"y":1200,"id":0,"down":true}}`: a point in screen pixels **in portrait position**; `down:false` lifts the finger, `id` tells fingers apart.
- `{"key":"GoHome"}`: `GoHome`, `GoBack`, `AppSwitch`, `Power`, `AudioVolumeUp`, `AudioVolumeDown`, `Enter`, `Backspace`, `ArrowLeft` and other W3C key names.
- `{"text":"hello"}`: types text. Anything beyond ASCII and pieces longer than 4 characters go through the Android clipboard and replace what is in it.
- `{"paste":"..."}`: pastes everything at once, with line breaks.

A frame is already turned the way the phone is held. A point `X, Y` of a frame scaled to the screen size `W`×`H` is this touch point:

| Rotation | x | y |
|---|---|---|
| 0 | X | Y |
| 1 | W − Y | X |
| 2 | W − X | H − Y |
| 3 | Y | H − X |

A complete example without libraries: [`tools/probe/api.py`](../tools/probe/api.py) and [`tools/probe/ws.py`](../tools/probe/ws.py).

## Limits

- Installing an APK holds the connection until it is done. A browser opens at most six connections, so start long work from a page with `?wait=false`.
- There are no key combinations (Ctrl+A) and no long presses of keys.
