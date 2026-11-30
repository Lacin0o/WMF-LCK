<div align="center">

# WMF Control — LCK Edition

**Fan control, thermal protection and live monitoring for Intel Macs with Apple T2 running Windows (Boot Camp).**

[![Release](https://img.shields.io/badge/version-1.5.0-4cc2ff.svg)](../../releases)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-1f5a78.svg)](#requirements)
[![Apple T2](https://img.shields.io/badge/Apple%20T2-SMC%20MMIO-4ade80.svg)](#how-it-works)
[![Language](https://img.shields.io/badge/UI-English%20%7C%20Sloven%C4%8Dina-fbbf24.svg)](#languages-and-themes)
[![License: MIT](https://img.shields.io/badge/license-MIT-8b93a1.svg)](LICENSE)

<img src="screenshot.png" alt="WMF Control main window" width="900">

*Dark dashboard with live graphs, fan gauges, profiles for adapter and battery, and a CPU limit as the last line of thermal protection.*

</div>

---

## Contents

- [Highlights](#highlights)
- [The main window](#the-main-window)
- [Thermal protection in three layers](#thermal-protection-in-three-layers)
- [Profiles and prediction](#profiles-and-prediction)
- [CPU limit](#cpu-limit)
- [Reliability](#reliability)
- [Installation](#installation)
- [Building](#building)
- [Files and command line](#files-and-command-line)
- [Troubleshooting](#troubleshooting)
- [Po slovensky](#po-slovensky)
- [Credits and license](#credits-and-license)

---

## Highlights

| | |
|---|---|
| **Direct T2 SMC access** | Reads and writes the System Management Controller through physical memory (MMIO `0xFE0B0000`) with the bundled `inpoutx64.dll`. 50+ sensors, every fan, no macOS needed. |
| **"Max CPU / dGPU" sensor** | Virtual sensor that follows the hotter of the CPU and the discrete GPU. Smart Setup uses it for every fan — on a MacBook Pro 16" both chips share the heat pipes. Works with gmux: when the dGPU is off it simply follows the CPU. |
| **Thermal protection, always on** | Fans speed up from 82 °C, reach maximum at 90 °C, all fans go to maximum at 92 °C — in every profile, Auto and Silent included. |
| **CPU limit** | If the fans are already at maximum and the chips keep heating up, the maximum CPU clock is lowered step by step (88 °C → 95 °C, down to 2400 MHz). The chips stay well below 98 °C. |
| **Adapter and battery** | Own profile and fan curves on battery, switched automatically when the adapter is unplugged. |
| **Live dashboard** | Graphs of CPU / dGPU temperature, fan speeds and CPU power; fan gauges with the current target; the hottest chip named in the header. |
| **Temperature in the tray** | CPU, dGPU or the hotter of the two as crisp Segoe UI digits, color coded, refreshed every second — also while the window is hidden. |
| **Self-healing** | Watchdog, sleep/resume recovery, re-asserted fan control, capped log file, atomic settings with backup. |
| **Slovak and English, blue and red** | Switch the language and the accent color right in the header. |

---

## The main window

- **Header** — the Mac model read from the firmware, status pills (thermal guard, adapter / battery, admin, active CPU limit), accent color dots and the SK / EN switch.
- **Fans tab** — one card per fan: big current speed, a gauge from minimum to maximum RPM with the requested target, the curve and quick buttons. Below it the profile and prediction strength as chips.
- **Sensors tab** — all temperatures, power, voltage and current readings, colored by temperature.
- **CPU limit tab** — the thermal CPU limit and caps per application (see [CPU limit](#cpu-limit)).
- **Live values** — graphs of the last minutes and the *Profiles* card for adapter and battery.
- **Bottom bar** — switches, big action buttons and a console with the newest log lines.

> Closing the window with **X** only hides it to the tray. Quit with **right click on the tray icon → Quit** — the fans are handed back to the SMC and the CPU limit is removed.

---

## Thermal protection in three layers

```mermaid
flowchart LR
    T[Hottest chip<br/>CPU / dGPU] --> A
    A["1 · Fan curve<br/>Max CPU/dGPU 62 → 93 °C<br/>+ prediction boost"] --> B
    B["2 · Thermal guard<br/>82 °C: minimum speed rises<br/>90 °C: fans at maximum<br/>92 °C: all fans at maximum at once"] --> C
    C["3 · CPU limit<br/>88 °C → 95 °C<br/>max clock down to 2400 MHz"]
```

| Temperature | What happens |
|---|---|
| below 62 °C | fans at their minimum (curve) |
| 62 → 93 °C | fans follow the curve, prediction may add up to +10 / +14 / +18 °C under CPU load |
| from 82 °C | **thermal guard**: minimum fan speed rises — also in *Auto* and *Silent* |
| 88 °C | **CPU limit** starts: the maximum clock is lowered gradually (no sudden drop) |
| 90 °C | thermal guard: fans at maximum |
| 92 °C | all fans at maximum immediately (released below 84 °C) |
| 95 °C | CPU limited to 2400 MHz (default) |

Only freshly read sensor values count. Impossible readings are ignored and a single jump of more than 20 °C has to be confirmed by the next reading, so one garbage value from the SMC can neither spin the fans up nor slow them down.

---

## Profiles and prediction

| Profile | Fans |
|---|---|
| **Auto** | controlled by the SMC like in macOS; the thermal guard steps in only when the SMC is too slow |
| **Predictive** | follow your curves; *prediction* spins them up before the temperature rises |
| **Silent** | at minimum until the thermal guard steps in |
| **Full Blast** | every fan at maximum |

**Prediction strength** (only in *Predictive*): *Off* uses the real temperature only, *Gentle / Balanced / Aggressive* add up to +10 / +14 / +18 °C to the curve input when the CPU power goes up. Only the CPU power counts — the idle power of the dGPU does not keep the boost on.

**Smart Setup** sets every fan to *Max CPU / dGPU, 62 → 93 °C*, profile *Predictive*, prediction *Balanced*.

**Adapter and battery** — turn on *Switch with power source* in the *Profiles* card. The battery set starts as a copy of the adapter settings; *Edit* chooses which set the Fans tab shows.

---

## CPU limit

Uses the standard Windows power API (`powrprof.dll`, the hidden `PROCFREQMAX` setting of the active power plan) — no drivers, no registry edits.

- **Thermal limit** (on by default): from the start temperature (88 °C) the maximum clock goes down linearly to the minimum (2400 MHz) at the end temperature (95 °C). Below the start temperature there is no limit.
- **Limit per application**: while e.g. `game.exe` is in the foreground the CPU does not go above the given clock — cooler and quieter in games that do not need full boost. The lower of all limits wins.
- **Safe**: the original value is restored on quit and on handover to a new instance; a limit left behind by a crash or *End task* is removed on the next start. Demo mode never touches the power plan.

---

## Reliability

- **Fan control is re-asserted** — the forced fan mode is checked every cycle and re-written every 20 s; after sleep the SMC often drops it silently.
- **Watchdog** — if the fan worker or the UI stops responding, the program restarts itself into the tray.
- **Fresh window after sleep** — the window is drawn with wgpu (DirectX 12), which recreates a lost surface; after a sleep the window is opened in a fresh instance.
- **Graceful handover** — a newly started copy asks the running one to quit by itself instead of killing it.
- **Never hangs on quit** — waiting for the worker is limited to 3 s; a panic in one cycle does not stop fan control.
- **Settings** are saved atomically with a backup (`config.json.bak`); a damaged file is restored from it. A UTF-8 BOM is accepted.
- **Log** — `wmf-control.log`, rotated at 4 MB (never more than ~8 MB), repeated messages at most once a minute.

---

## Installation

### Requirements

- Intel Mac with Windows 10 / 11 in Boot Camp — made for the **Apple T2** generation (MacBook Pro 13" / 15" / 16" 2018–2020, MacBook Air 2018–2020, iMac Pro, Mac mini 2018), works on older Intel Macs too (`--no-mmio`).
- Administrator rights (the program asks via UAC).
- *Memory Integrity* (Core isolation) must be off for `inpoutx64.dll` — see [Troubleshooting](#troubleshooting).

### Steps

1. Download `wmf-control-windows.zip` from **Actions** (latest successful build → *Artifacts*) or from **Releases**.
2. Extract `wmf-control.exe` and `inpoutx64.dll` into one folder, e.g. `%LOCALAPPDATA%\Programs\WMF Control`.
3. Run `wmf-control.exe` and confirm UAC.
4. Click **Smart Setup** — done. Optionally turn on *Start with Windows* (Task Scheduler, no UAC prompt at logon).

**Updating:** quit via the tray icon, overwrite both files, start again. Settings stay in `%APPDATA%\WMF Control\`.

---

## Building

**Without installing anything** — every push to this repository builds the Windows executable with GitHub Actions (`.github/workflows/build.yml`). The result is in *Actions → latest run → Artifacts → wmf-control-windows*.

**Locally** — install [Rust](https://rustup.rs) with the MSVC toolchain (Visual Studio Build Tools), then:

```powershell
git clone https://github.com/Lacin0o/WMF-LCK.git
cd WMF-LCK
cargo build --release
copy driver\inpoutx64.dll target\release\
```

Tests run on any platform against a simulated SMC: `cargo test`.

---

## Files and command line

| File | Location |
|---|---|
| Settings | `%APPDATA%\WMF Control\config.json` (+ `config.json.bak`) |
| Log | `%APPDATA%\WMF Control\wmf-control.log` (+ `.log.1`) — *Open log* in the bottom bar |
| CPU limit state | `%APPDATA%\WMF Control\cpu-limit-state.json` |
| Portable mode | a `config.json` next to `wmf-control.exe` is used instead |

| Argument | Description |
|---|---|
| `--minimized`, `--tray` | start hidden in the tray |
| `--show` | always open the window (ignores *Start hidden*) |
| `--demo` | simulated SMC, no driver needed, never touches the hardware or the power plan |
| `--no-mmio` | legacy port I/O for Macs without T2 |
| `--dump` | write every SMC key to `smc-dump.txt` (only while WMF Control is not running) |
| `--selftest` | SMC write test into `selftest.txt` (only while WMF Control is not running) |
| `--register-autostart` | re-create the Task Scheduler entry for the current path |

---

## Troubleshooting

| Problem | Solution |
|---|---|
| *Cannot access the SMC* | `inpoutx64.dll` must be next to the exe and the program must run as administrator. With *Memory Integrity* on, Windows blocks the driver: *Windows Security → Device security → Core isolation → Memory integrity → Off*, restart. |
| Fans go back to automatic | Fixed by the re-assert logic; if it happens, the log shows *SMC dropped forced mode*. *Reconnect SMC* forces a full re-init. |
| Window stays white | Fixed by the DirectX 12 renderer; send `wmf-control.log` if it ever happens again. |
| CPU feels slower | Look at the *CPU limit* tab — the header shows a yellow *CPU limit* pill whenever a limit is active. |
| Something odd happened | *Open log* in the bottom bar: start-up info, thermal guard and CPU limit events, SMC errors, watchdog restarts. |

> **Security note:** `inpoutx64.dll` gives programs on this PC access to physical memory, which is why Windows blocks it while *Memory Integrity* is on. Turning it off for WMF Control is a conscious trade-off.

---

## Po slovensky

**WMF Control — LCK Edition** riadi ventilátory a chráni pred prehriatím Intel Macy s čipom Apple T2 vo Windowse (Boot Camp).

- **Smart nastavenie** — jedným klikom: všetky ventilátory podľa teplejšieho z CPU / dGPU (62 → 93 °C), profil *Prediktívny*, vyvážená predikcia.
- **Tepelná ochrana (vždy zapnutá)** — od 82 °C ventilátory zrýchľujú, pri 90 °C sú na maxime, pri 92 °C okamžite všetky na maximum, v každom profile.
- **Limit CPU** — keď už ani ventilátory na maxime nestačia, od 88 °C postupne znižuje maximálnu frekvenciu CPU až na 2400 MHz pri 95 °C. Čipy zostanú bezpečne pod 98 °C. Dá sa nastaviť aj limit pre konkrétnu aplikáciu.
- **Adaptér a batéria** — vlastný profil a krivky na batérii, prepínajú sa samy.
- **Živé grafy**, teplota v ikone v lište, slovenčina / angličtina a modrá / červená farba priamo v hlavičke okna.
- **Ukončenie:** X v okne program iba skryje do lišty; vypína sa pravým klikom na ikonu v lište → *Ukončiť*. Ventilátory sa vrátia systému a limit CPU sa zruší.
- **Log:** tlačidlo *Otvoriť log* v spodnom paneli.

---

## Credits and license

- Based on **[WMF Control — T2 Edition](https://github.com/Gleb200/WMF-Control-T2-Edition)** by Gleb200 (MIT). The CPU limit is adapted from its v1.4.0 *CPU Clock Control*.
- Visual style inspired by **[gpu-undervolt](https://github.com/Lacin0o/gpu-undervolt)**.
- Hardware access through **InpOut32/64** (Highrez), see `driver/license.txt`.
- UI with [egui / eframe](https://github.com/emilk/egui).

Released under the **MIT License**. Use at your own risk — fan and CPU control writes to the hardware of your Mac.
