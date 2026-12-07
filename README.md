# HRLink

HRLink connects to a BLE heart-rate sensor and publishes its data, based on
[iron-heart](https://github.com/nullstalgia/iron-heart) by
[nullstalgia](https://github.com/nullstalgia): the live BPM on an HTTP endpoint and in
single-value `bpm` / `rr` text files. A small terminal UI picks the device and shows the readout.

## ✨ Features

- ❤️ Works with any BLE Heart Rate Monitor (Polar, Coospo, etc.)
- 📡 HTTP endpoint serving the current BPM — poll it from any client, no extra scripts
- 📝 `bpm` and `rr` files, one value each — perfect for an OBS Text Source
- 📈 Terminal UI: live BPM, RR interval, battery, session high/low, BPM/RR charts
- 🎚️ Heart-rate zones: a second screen with the BPM cell and chart colored by zone
  (bounds at 60/70/80/90 % of `max_bpm`) and a legend naming each zone's range
- ⌨️ Quick keys: `r` toggles the RR chart, `z` the zone background bands (session-only), `t` the
  zone palette (saved); `v` switches the view and saves it as the start view
- 📊 Session average and last-2-minute average shown next to the session high/low
- 🔁 Quick reconnect to the saved device on startup
- 🧪 Dummy mode — test the outputs without owning a sensor

<img src="assets/screenshots/scr_01.png" width="400" alt="BPM+RR view"> &nbsp;&nbsp;&nbsp; <img src="assets/screenshots/scr_02.png" width="400" alt="Zones view">

## 🚀 Usage

1. Run `hrlink.exe`
2. Power on the sensor, pick it in the device list, press `enter`
3. The TUI title shows the published URL (default `http://127.0.0.1:62151/bpm`) — point your
   client at it

## 🖥️ Training Session

Each session is saved as a JSON record and an HTML report — summary stats and heart-rate chart with zones.

<img src="assets/screenshots/scr_03.png" width="400" alt="Session report"> &nbsp;&nbsp;&nbsp; <img src="assets/screenshots/scr_04.png" width="400" alt="Time in zones">

## ⚙️ Configuration

`hrlink.toml` sits next to the executable (always for `portable` builds) or in
`%APPDATA%\hrlink\`. Value types are strict: a boolean key takes only `true`/`false`,
number keys only numbers, string keys only quoted strings — a quoted or mismatched value
(`enabled = "yes"`) is not coerced. A configuration that fails validation (unknown sections
or keys, mistyped or out-of-range values, removed legacy keys) does not stop the app: a
warning naming the offending key is logged, the app starts with its built-in defaults, and
the file is rewritten with the defaults (skipped with `-n/--no_save`).

| Key | Default | What it does |
| --- | --- | --- |
| `ble.saved_name` / `ble.saved_address` | `""` | device to reconnect to automatically |
| `ble.never_ask_to_save` | `false` | never ask to remember the connected device |
| `ble.rr_ignore_after_empty` | `0` | updates to discard after one that reports no RR |
| `ble.packet_timeout_secs` | `30` | seconds without packets before "disconnected" |
| `http.enabled` | `true` | publish the live BPM over HTTP |
| `http.url` | `127.0.0.1:62151/bpm` | `host:port/path`, no scheme |
| `misc.log_level` | `debug` | `off`, `error`, `warn`, `info`, `debug`, `trace` |
| `misc.write_bpm_to_file` | `false` | write the current BPM to `bpm_file_path` |
| `misc.write_rr_to_file` | `false` | write the latest RR interval (ms) to `rr_file_path` |
| `misc.bpm_file_path` | `bpm` | path of the BPM output file |
| `misc.rr_file_path` | `rr` | path of the RR output file |
| `dummy.enabled` | `false` | ignore BLE, simulate heart rate for testing |
| `dummy.low_bpm` / `dummy.high_bpm` | `50` / `120` | simulated BPM band |
| `dummy.bpm_speed` | `1.5` | simulated packets per second |
| `dummy.loops_before_dc` | `2` | full band cycles per simulated disconnect, `0` = never |
| `tui.session_stats_use_12hr` | `true` | 12-hour timestamps in session stats |
| `tui.chart_rr_enabled` | `true` | show the RR chart (the BPM chart is always shown) |
| `tui.charts_combine` | `true` | stack the charts instead of side-by-side |
| `tui.chart_rr_max` | `2.0` | RR chart scale maximum, in seconds |
| `tui.chart_rr_clamp_high` / `tui.chart_rr_clamp_low` | `true` / `false` | clamp RR values to the chart scale |
| `tui.view_mode` | `bpm_rr` | which dashboard view a run starts with: `bpm_rr` or `zones` |
| `zones.enabled` | `true` | compute the current zone and paint the zone background bands in the BPM+RR chart (`z` toggles the bands, session-only); the zones view stays reachable via `v` either way |
| `zones.max_bpm` | `190` | your maximum BPM (100-250); zone bounds sit at 60/70/80/90 % of it |
| `zones.theme` | `ghost` | zone color theme, darkest first: `ghost`, `darkest`, `darker`, `dim` (cycle with `t`, saved) |
| `session.enabled` | `true` | write a per-session JSON record plus an HTML report; needs an app restart to change |
| `session.dir` | `sessions` | where the session files go: a relative path joins the configuration file's directory |

## 🔧 Building

```sh
cargo build --release --features portable
```

Windows is the supported target; on Linux also install `libdbus-1-dev` for the BLE backend.

---

MIT licensed — see [LICENSE](LICENSE).
