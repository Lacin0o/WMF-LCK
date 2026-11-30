# WMF Control: Windows Mac Fan Control (Apple T2 & AI Edition)

[![Release](https://img.shields.io/badge/release-v1.3.0-blue.svg)](https://github.com/Gleb200/WMF-Control-T2-Edition/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Platform: Windows 10 | 11 (x64)](https://img.shields.io/badge/Platform-Windows%2010%20%7C%2011%20(x64)-informational.svg)]()
[![AI Powered](https://img.shields.io/badge/AI-Predictive%20Cooling-00d2ff.svg)]()

**Lightweight, ultra-low-overhead fan control, sensor monitor, and feedforward AI thermal manager for Intel Macs running Windows 10/11 through Boot Camp.**

Specially engineered and optimized for **Apple T2 chip models** (MacBook Pro 16" 2019, MacBook Pro 13"/15" 2018-2020, MacBook Air 2018-2020, iMac Pro, Mac mini 2018), while providing full backwards compatibility with earlier Intel Macs.
<img src="https://github.com/user-attachments/assets/1af05750-0a85-4532-87a8-2feeca81b707" />

> **WMF Control (Apple T2 & AI Thermal Edition)** | **License:** MIT

---

## Changes in this build (community patch)

* **Temperature in the tray icon** – right-click the tray icon → *Temperature in tray icon* → Off / CPU / dGPU / Max (CPU / dGPU), or in *Preferences*. Colored green / orange / red, refreshed every second, also while the window is hidden.
* **Virtual sensor "Max CPU / dGPU" (`@MAX`)** – usable for any fan curve; **Smart Setup** now uses it for all fans when the Mac has a discrete GPU. Works with gmux: while the dGPU is powered off it simply follows the CPU.
* **Thermal guard (always on, every profile incl. Auto and Silent)** – from 82 °C the minimum fan speed rises, at 90 °C it reaches maximum, at 92 °C all fans go to maximum immediately (released below 84 °C). Replaces the old 98 °C overheat guard.
* **Slovak translation** – *Preferences → Language*: Automatic (follows Windows) / Slovenčina / English.
* **CPU limit (from upstream v1.4.0, adapted)** – last line of the thermal protection: from 88 °C the maximum CPU clock (`PROCFREQMAX` of the active power plan, via `powrprof.dll`) is lowered step by step down to 2400 MHz at 95 °C, so the chips stay well below 98 °C even when the fans are already at maximum. Optional caps per foreground application (e.g. `game.exe → 2500 MHz`). The original value is restored on quit; a limit left behind by a crash is removed on the next start. Tab *CPU limit*.
* **Graceful handover** – a newly started copy asks the running one to quit by itself (fans and CPU limit restored, tray icon removed) instead of killing it.
* **Tray digits in Segoe UI Bold** with a thin outline (readable on light and dark taskbars); `config.json` with a UTF-8 BOM is read correctly; the header names the hottest chip.
* **New design** (in the style of gpu-undervolt): dark cards with an accent color (blue or red, *More → Accent color*), Mac model in the title, status pills (thermal guard, power source, admin, SK/EN), fan gauges with the current target, live graphs (CPU / dGPU temperature, fan speeds, CPU power), profiles card with switching by power source, a bottom bar with switches and big action buttons and a console with the latest log lines. Drawing uses wgpu (DirectX 12) so the window no longer stays white after being hidden in the tray.
* **Closing the window (X / Alt+F4) only hides it to the tray** – the program is quit only from the tray menu (right click → *Quit*). The *Custom curve* profile is now called **Predictive**.
* **Separate settings on battery** – profile and fan curves of their own while unplugged (*Fans* panel → *Separate fan settings on battery*).
* **Log file** – `%APPDATA%\WMF Control\wmf-control.log`: start-up info, profile/mode changes, power source changes, thermal guard events, SMC errors, rejected sensor glitches, watchdog restarts, crashes. Rotated at 4 MB (one old file kept) → never more than ~8 MB; repeated messages are throttled to once a minute.
* **Reliability**
  * forced fan mode is verified every cycle and re-written every 20 s (SMC silently dropping it after resume was the "fans go back to Windows" problem); all targets re-sent after resume;
  * SMC re-init no longer reloads the driver / re-maps memory / runs PowerShell on every wake; the WMI query runs once with an 8 s timeout;
  * impossible sensor values are ignored and one-off jumps of > 20 °C need confirmation in the next cycle;
  * fan ramp rates are per second (the fans used to react half as fast while in the tray);
  * the *Refresh* setting (2 s / 5 s) now actually applies;
  * predictive cooling uses CPU power only (dGPU / system power kept the boost on all the time on a MacBook Pro 16");
  * `config.json` is saved atomically with a `config.json.bak` backup; a damaged file is restored from the backup instead of silently resetting everything;
  * `--dump` / `--selftest` no longer kill the running instance (that left the fans stuck at a fixed speed);
  * Quit can't hang on a stuck worker; a panic in one cycle doesn't stop fan control; a **watchdog** restarts the program if the worker or the UI stays unresponsive.

---

## What's New in v1.3.0: Adaptive Predictive AI Thermal Control

Traditional fan control is reactive: it waits for the silicon crystal to reach 85-95 °C and throttle before spinning up fans. Because copper heat pipes and aluminum heatsinks have significant thermal inertia, heat saturates the chassis long before the fans catch up.

**WMF Control v1.3.0 introduces an Adaptive Feedforward AI Thermal Engine** that anticipates heat surges in advance and ramps up cooling before silicon temperatures spike.

### Key AI & Thermal Features:

* **Multivariate Feedforward Telemetry:**
  Continuously monitors instantaneous CPU Package Power (Watts via SMC `PCPT`/`PCTR`/`PCPC`), real-time microsecond CPU load (`GetSystemTimes` with <0.01% overhead), and temperature rate of change ($dT/dt$ in °C/sec).

* **Virtual Predicted Temperature Engine:**
  Calculates an anticipatory virtual temperature fed directly into the fan curve:
  $$\text{PredictedTemp} = \text{RealTemp} + \text{ThermalGain} \cdot \max(0, P - P_{\text{idle}}) + \text{DerivativeGain} \cdot \max(0, dT/dt)$$

* **Smart Idle Power Deadzone (Silence in Daily Tasks):**
  A calibrated power threshold ($P_{\text{idle}}$: 20W in Balanced, 25W in Silent, 14W in Aggressive) ensures that transient browser tab opening, document editing, and 1080p video streaming maintain **0.0 °C boost**, keeping the fans at dead-silent idle (~1800 RPM).

* **Acoustic Power Curve ($\text{ratio}^{1.4}$):**
  Non-linear acoustic mapping replaces aggressive linear ramps. Between 60 °C and 75 °C, fans remain whispering quiet (2000-3400 RPM), seamlessly accelerating toward maximum power only when temperatures approach 85-95 °C under heavy sustained workload.

* **Spike Immunity (Attack Delay ~1.5-2.0s):**
  Ignores transient 1-second micro-spikes (like opening an app or searching a directory), preventing annoying fan revving cycles.

* **Smooth Release & Latent Heat Purge (4-6s):**
  When heavy workload ceases, the engine holds fan RPM momentarily to flush out latent heat trapped in the fin stacks before gently returning to base RPM.

* **Continuous Online Self-Calibration:**
  The AI engine continuously self-calibrates the thermal gain coefficient ($\text{ThermalGain}$) against physical heating deltas, automatically adapting to your MacBook's specific thermal paste condition, ambient temperature, and chassis airflow.

* **1-Click Smart AI Setup:**
  One click in the top bar automatically detects available SMC sensors, picks the optimal CPU sensor (`TCXC` PECI $\to$ `TC0E`/`TC0F` Die $\to$ `TC0P` Proximity $\to$ `TC1C`), identifies discrete GPUs (`TG0D`/`TG0P`), configures tailored acoustic fan curves (62 °C $\to$ 93 °C), activates Balanced AI mode, and saves to `config.json`.

* **Safe Overheat Guard (98 °C / 90 °C):**
  Monitors primary die sensors with hysteresis, safeguarding against thermal runaway without false-tripping on short Intel Turbo Boost single-core spikes.

* **Compact Color-Coded Sensors View:**
  Default clean view displays essential thermals and power rails with real-time color indicators: Green (<65 °C), Yellow/Orange (65-82 °C), Red (>82 °C), and a 1-click toggle to expand all 50+ raw SMC keys.

---

## T2 Hardware Architecture & Background Efficiency

* **Dual-Fan T2 Support (Fan 2 0x86 SMC Error Fix):**
  On Apple T2 machines (e.g. MacBookPro16,1), writing to minimum fan speed registers (`F0Mn`, `F1Mn`) is unsupported and returns hardware error `0x86`. WMF Control eliminates `FnMn` writes, controlling both fans via target speed keys (`F0Tg`, `F1Tg`) in forced mode (`FnMd=1`) with big-endian `fpe2` encoding.
* **Ultra-Low Background CPU Usage (~0.1% - 0.3%):**
  When minimized to tray, polling of dormant sensors halts entirely. Background monitoring checks only the active curve sensors, emergency guards, and live RPMs at a relaxed 2000 ms interval.
* **Battery-Safe Windows Autostart:**
  Task Scheduler configuration enforces `<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>` and `<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>`, guaranteeing startup on battery power without hanging in `Queued` state.
* **Zero Console Window / Silent Tray Startup:**
  Pure Windows GUI application (`#![windows_subsystem = "windows"]`, no `AllocConsole()`). Supports `--minimized` to launch directly into tray without flickering terminal boxes.
* **Shared Memory CPU Temp for External Widgets (`Local\WMF_CpuTemp`):**
  Writes current silicon temperature into a Windows named shared memory section (`Local\WMF_CpuTemp`, 4-byte `f32`) for Rainmeter skins and third-party monitoring utilities.

---

## Features

- Real-time RPM for each fan (current / min / max).
- Three control modes per fan:
  - **Auto**: default Apple SMC hardware control.
  - **Constant RPM**: fixed custom speed.
  - **Sensor-based**: smooth acoustic temperature curve between user-defined min and max thresholds.
- 50+ temperature, power (Watts), voltage, and current sensors read directly from SMC registers.
- **Adaptive Predictive AI Cooling**: feedforward thermal control with continuous self-calibration.
- **1-Click Smart Setup**: automated hardware sensor detection and curve optimization.
- **Full Blast**: instant toggle to spin all fans up to 100% max speed.
- **Emergency Overheat Guard**: safety threshold automatically boosts fans if silicon reaches 98 °C.
- **Clean SMC Reset**: switching to Auto or quitting cleanly restores default Apple SMC automatic management (`FnMd=0`).
- °C / °F units, configurable polling interval, and dark-themed interface built with `egui`.

---

## Installation & Quick Start

1. Download **`WMF-Control-T2-v1.3.0-win64.zip`** from [Releases](https://github.com/Gleb200/WMF-Control-T2-Edition/releases).
2. Extract the archive into a folder of your choice (e.g. `C:\Users\<YourUser>\AppData\Local\Programs\WMFControl` or any portable directory).
3. Right-click **`wmf-control.exe`** and select **Run as administrator** (or approve the UAC prompt). The included `inpoutx64.dll` driver provides physical MMIO access to the T2 chip (`0xFE0B0000`).
4. Click **`Smart Setup`** (or let it configure automatically on initial launch) to apply recommended sensors and acoustic fan curves.
5. Check **Start with Windows (Task Scheduler, no UAC)** in Preferences to enable silent autostart on logon.

---

## Command Line Arguments

| Argument | Description |
|---|---|
| `--minimized`, `/tray` | Launch directly into the system tray without showing the main window. |
| `--demo` | Runs on simulated SMC sensor data (no administrator privileges or driver required). |
| `--dump` | Writes all detected SMC keys and raw values to `smc-dump.txt`. |
| `--no-mmio` | Forces legacy port I/O access (for pre-2018 non-T2 Macs). |
| `--selftest` | Performs diagnostic SMC write tests and writes results to `selftest.txt`. |

---

## Hardware Access & Drivers

| Driver | Port I/O | MMIO (Apple T2) |
|---|---|---|
| **inpoutx64.dll** (included) | Yes | Yes |
| WinRing0x64.dll | Yes | Blocked by Windows Defender / driver blocklist |

The SMC on Apple T2 Macs is mapped to physical memory via MMIO (`0xFE0B0000`, discovered via ACPI `APP0001`). `inpoutx64.dll` handles physical memory mapping (`MapPhysToLin`).

---

## Building from Source

Prerequisites:
- [Rust toolchain](https://rustup.rs/) (edition 2024 / 1.85+)
- MinGW or MSVC toolchain (`x86_64-pc-windows-gnu` / `x86_64-pc-windows-msvc`)

```powershell
# Clone repository
git clone https://github.com/Gleb200/WMF-Control-T2-Edition.git
cd WMF-Control-T2-Edition

# Build release executable
cargo build --release
```
`build.rs` will automatically embed the required administrator manifest and copy `driver\inpoutx64.dll` next to the compiled `target\release\wmf-control.exe`.

---

## Support the Project

If you find WMF Control useful and would like to support independent open-source development and hardware optimization for Intel & Apple T2 Macs on Windows:

* **Boosty (Bank Cards / International):**  
  [https://boosty.to/gringleb/donate](https://boosty.to/gringleb/donate)
* **NOWPayments (Crypto — USDT, TON, BTC, and 100+ coins):**  
  [https://nowpayments.io/donation/glebgrin](https://nowpayments.io/donation/glebgrin)

<a href="https://nowpayments.io/donation?api_key=88010831-497e-4981-af20-69e6dc850a90" target="_blank" rel="noreferrer noopener"><img src="https://nowpayments.io/images/embeds/donation-button-black.svg" alt="Crypto donation button by NOWPayments"></a>

---

## License

* Linux `applesmc` kernel driver maintainers and the `t2linux` project for hardware research.
* Licensed under the [MIT License](LICENSE).
