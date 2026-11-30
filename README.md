<p align="center">
  <img src="assets/icon.png" width="96" alt="WMF Control icon">
</p>

<h1 align="center">WMF Control — LCK Edition</h1>

<p align="center">
  <b>Fan control, thermal protection and live monitoring for Intel Macs with Apple T2 under Boot Camp</b><br>
  made on a MacBook Pro 16" 2019 (i9-9980HK) · direct SMC access · EN / SK · blue / red theme
</p>

<p align="center">
  <a href="https://github.com/Lacin0o/WMF-LCK/actions/workflows/build.yml"><img src="https://github.com/Lacin0o/WMF-LCK/actions/workflows/build.yml/badge.svg" alt="Build EXE"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6" alt="Windows 10 | 11">
  <img src="https://img.shields.io/badge/Apple%20T2-SMC%20MMIO-46bdf7" alt="Apple T2 SMC MMIO">
  <img src="https://img.shields.io/badge/Rust-egui%20%2B%20wgpu-B7410E" alt="Rust egui wgpu">
  <img src="https://img.shields.io/badge/license-MIT-8b93a1" alt="MIT">
</p>

<p align="center">
  <img src="docs/screenshot.png" width="860" alt="WMF Control - Fans tab">
</p>

The app talks to the **System Management Controller** of the Mac directly - on T2 machines through physical memory
(MMIO `0xFE0B0000`) with the bundled `inpoutx64.dll` - and drives every fan with temperature curves, a predictive boost
and a thermal guard. When even the fans at maximum are not enough, it lowers the **maximum CPU clock** through the
standard Windows power API. **No macOS, no HWiNFO, nothing flashed**: *Quit* always hands the fans back to the SMC and
removes the CPU limit.

> The goal: quiet when idle, and **never anywhere near 98 °C** under load - the CPU and the dGPU of a MacBook Pro 16"
> share the heat pipes, so the fans follow whichever chip is hotter.

---

## Contents
- [What you get](#what-you-get)
- [Screenshots](#screenshots)
- [Thermal protection](#thermal-protection)
- [Quick start](#quick-start)
- [How to](#how-to)
- [Safety and recovery](#safety-and-recovery)
- [t2-gmux-uefi (iGPU / dGPU)](#t2-gmux-uefi-igpu--dgpu)
- [Technical notes](#technical-notes)
- [Building](#building)
- [Slovensky](#slovensky)

## What you get

| Feature | What it does |
|---|---|
| 🌀 **Fan cards** | every fan with its live speed, a gauge from minimum to maximum RPM with the **target** mark, its curve and quick *Edit curve* / *Auto* buttons |
| 🌡️ **Max CPU / dGPU sensor** | a virtual sensor that follows the hotter chip; **Smart Setup** puts every fan on it (62 → 93 °C), profile *Predictive*, prediction *Balanced* |
| 🛡️ **Thermal guard** | always on, in every profile incl. *Auto* and *Silent*: from 82 °C the fans speed up, at 90 °C they are at maximum, at 92 °C all fans go to maximum at once |
| 🧊 **CPU limit** | last line of defence: at 88 °C Turbo Boost goes off (back on below 84 °C), up to 95 °C the clock drops to 2000 MHz; optional caps per application |
| 🚀 **Turbo Boost** | on / off switch; the original Windows setting comes back on quit |
| ⚡ **CPU power limit** | caps the package power in watts (PL1 / PL2) with a live estimate of the reachable clock - the only way to cap the CPU inside the turbo range under Boot Camp |
| 🔮 **Prediction** | *Gentle / Balanced / Aggressive* add up to +10 / +14 / +18 °C to the curve input as soon as the CPU power rises - the fans start before the heat arrives |
| 🔌🔋 **Profiles adapter / battery** | own profile and curves on battery, switched automatically when the adapter is (un)plugged |
| 📈 **Live values** | graphs of CPU and dGPU temperature, the **average speed of both fans** and the **average CPU clock** of all cores (as in Task Manager), next to the *Profiles* card |
| 🗂️ **Tray** | temperature digits (CPU, dGPU or the hotter one) in Segoe UI, colour coded, also while the window is hidden; *X* only hides the window, quit from the tray menu |
| 🛟 **Self-healing** | fan control re-asserted every 20 s and after sleep, watchdog restart, clean handover between instances, settings with backup, size-capped log |
| 🎨 **EN / SK, blue / red** | language and accent switch right in the header (same palette as [gpu-undervolt](https://github.com/Lacin0o/gpu-undervolt)) |
| 🧾 **Console** | the newest log lines at the bottom of the window; the full log one click away |

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/screenshot_red.png" alt="Red theme"><br>
      <sub><b>Red theme</b> - Fans tab with the fan gauges and their targets; switch the colour with the two dots next to <i>EN / SK</i></sub></td>
    <td width="50%"><img src="assets/icon.png" width="120" alt="Blue icon"> <img src="assets/icon_red.png" width="120" alt="Red icon"><br>
      <sub><b>Icon</b> - the tray fan follows the accent colour; with a temperature selected the tray shows digits instead</sub></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/tray.png" width="560" alt="Tray"><br>
      <sub><b>Tray</b> - the hottest chip (here 65 °C) right in the notification area</sub></td>
  </tr>
</table>

<sub>Real screenshots from a MacBook Pro 16" 2019; the blue one at the top is the red one recoloured to the blue accent.</sub>

## Thermal protection

```mermaid
flowchart LR
    T[Hottest chip<br/>CPU or dGPU] --> A["1 · Fan curve<br/>62 → 93 °C<br/>+ prediction"]
    A --> B["2 · Thermal guard<br/>82 °C faster<br/>90 °C maximum<br/>92 °C all at maximum"]
    B --> C["3 · CPU limit<br/>88 °C Turbo off<br/>95 °C 2000 MHz"]
```

| Temperature | Fans | CPU |
|---|---|---|
| below 62 °C | minimum (curve) | no limit |
| 62 → 93 °C | follow the curve (+ prediction under load) | no limit |
| from 82 °C | **thermal guard**: minimum speed rises - also in *Auto* / *Silent* | no limit |
| 88 °C | ↑ | **Turbo Boost off** (back on below 84 °C) |
| 90 °C | maximum | base clock → ↓ |
| 92 °C | **all fans at maximum at once** (released below 84 °C) | ↓ |
| 95 °C | maximum | **2000 MHz** |

- Only freshly read values count. Impossible readings are ignored, a single jump of more than 20 °C has to be confirmed
  by the next reading - one garbage value from the SMC can neither spin the fans up nor slow them down.
- All thresholds of the CPU limit are adjustable in the *CPU limit* tab; the fan curve with *Edit curve*.

**Profiles**

| Profile | Fans |
|---|---|
| Auto | the SMC decides, like in macOS; the guard steps in only when the SMC is too slow |
| **Predictive** | your curves + prediction |
| Silent | minimum until the guard steps in |
| Full Blast | everything at maximum |

## Quick start

**Download:** GitHub Actions builds `wmf-control.exe` on every push to `main` -
**Actions → latest run → Artifacts → wmf-control-windows** (exe + `inpoutx64.dll`).
The exe is unsigned, so SmartScreen may complain - build it yourself from source if in doubt.

1. Extract both files into one folder, e.g. `%LOCALAPPDATA%\Programs\WMF Control`.
2. Run `wmf-control.exe` and confirm UAC (the SMC needs administrator rights).
3. Press **Smart Setup** - done. Optionally switch on *Start with Windows* (Task Scheduler, no UAC prompt at logon) and
   *Start hidden in tray*.

**Update:** tray icon → *Quit*, overwrite both files, start again. Settings stay in `%APPDATA%\WMF Control\`.

## How to

<details>
<summary><b>Tune the fans</b></summary>

1. *Smart Setup* is a good start: every fan on *Max CPU / dGPU 62 → 93 °C*, profile *Predictive*, prediction *Balanced*.
2. Too loud at light load → raise the first value of the curve (*Edit curve*) or set prediction to *Gentle*.
3. Too hot under load → lower the second value or set prediction to *Aggressive*.
4. A fan can also run at a constant speed or stay on *Auto* (the SMC decides) - per fan, per profile.
</details>

<details>
<summary><b>Adapter and battery</b></summary>

- *Profiles* card → **Switch with power source** on. The battery set starts as a copy of the adapter settings.
- *Edit* next to *Adapter* / *Battery* chooses which set the *Fans* tab shows; the pills in the header show what is
  active right now.
- Typical: adapter = *Predictive*, battery = *Silent* - the thermal guard and the CPU limit protect both.
</details>

<details>
<summary><b>CPU limit and per-app caps</b></summary>

- *CPU limit* tab → **Thermal CPU limit** (on by default): at 88 °C Turbo Boost goes off (back on below 84 °C);
  if it keeps getting hotter the clock drops below the base clock, down to 2000 MHz at 95 °C. The header shows a yellow *CPU limit* pill whenever a limit is active; the live graph shows the clock.
- **Turbo Boost** switch at the top of the tab: off = the CPU stays at its base clock (2.4 GHz on the i9-9980HK).
  The header shows a yellow *Turbo off* pill while it is off.
- **CPU power limit** slider: how many watts the CPU may draw (e.g. 30 W instead of the firmware's 45+ W). The card shows
  an estimate of the clock at that power (all cores / one core). 10-45 W are real limits (45 W = Intel TDP); the last
  notch = WMF sets no limit and Apple's own limits apply (up to ~80 W short-term, ~55-65 W sustained). Presets:

  | Preset | Power | All cores | One core |
  |---|---|---|---|
  | Battery | 10 W | ≈ 1.1 GHz | ≈ 3.1 GHz |
  | Quiet | 15 W | ≈ 1.6 GHz | ≈ 4.1 GHz |
  | Balanced | 20 W | ≈ 1.9 GHz | ≈ 4.6 GHz |
  | Performance | 30 W | ≈ 2.4 GHz | 5.0 GHz |
  | TDP | 45 W | ≈ 2.9 GHz | 5.0 GHz |
  | Apple | no limit | ≈ 3.2-3.9 GHz | 5.0 GHz |

> **Why watts and not GHz?** Under Boot Camp Windows drives the CPU through the old ACPI P-states, where the whole
> turbo range is one single state - Windows can only switch turbo on or off. Check yours with
> `Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Kernel-Processor-Power'; Id=55} -MaxEvents 1`:
> *ACPI Performance (P) / Throttle (T) States* = no frequency caps inside the turbo range. A power limit works anyway.
- **Limit per application**: type the exe name (Task Manager → *Details*) and a clock, e.g. `game.exe → 2500 MHz`.
  While that app is in the foreground the CPU does not go above it - cooler and quieter. The lower of all limits wins.
</details>

<details>
<summary><b>Tray</b></summary>

- *Tray icon*: *Fan* (icon) or *CPU* / *dGPU* / *Max* as digits - green below 65 °C, amber to 82 °C, red above.
- The tooltip shows the profile, temperatures and fan speeds; the menu switches profiles and quits.
- Closing the window (*X*, Alt+F4) only hides it. **Quit = right click on the tray icon → Quit** - fans back to the SMC,
  CPU limit removed.
</details>

## Safety and recovery

| Situation | What happens |
|---|---|
| **Quit** (tray) | every fan back to SMC automatic control, CPU limit back to the original value |
| A new copy is started | it asks the running one to quit by itself (fans, CPU limit and tray icon cleaned up); terminated only after 6 s |
| Sleep / resume | detected; the SMC connection is checked and every fan target written again |
| SMC silently drops forced mode | checked every cycle, re-written every 20 s - logged as *SMC dropped forced mode* |
| Fan worker or window stops responding | the watchdog restarts the program into the tray (logged) |
| Crash or *End task* with a CPU limit active | the limit is removed on the next start (`cpu-limit-state.json`) |
| Damaged `config.json` | restored from `config.json.bak`, the damaged file kept as `.broken` |
| A curve sensor disappears | that fan goes to maximum (fail-safe) |
| Logs | `%APPDATA%\WMF Control\wmf-control.log`, rotated at 4 MB, never more than ~8 MB |

> ⚠️ `inpoutx64.dll` gives programs on this PC access to physical memory - that is why Windows blocks it while
> *Memory Integrity* (Core isolation) is on. Turning it off for WMF Control is a conscious trade-off. Fan and CPU control
> write to the hardware of your Mac; use at your own risk.

## t2-gmux-uefi (iGPU / dGPU)

Works with [t2-gmux-uefi](https://github.com/Osaul4ik/t2-gmux-uefi):

| Mode | Behaviour |
|---|---|
| **Radeon only** (standard Boot Camp) | everything as usual; the dGPU sensor is part of *Max CPU / dGPU* |
| **Intel + Radeon** | everything works; the window is drawn on the GPU that drives the display (low-power preference) |
| **Intel only** (Radeon off) | the dGPU reads as *off*, *Max CPU / dGPU* simply follows the CPU - nothing wakes the Radeon up |

## Technical notes

<details>
<summary><b>How it works</b></summary>

| Part | Implementation |
|---|---|
| SMC access | T2: MMIO at `0xFE0B0000` (address from WMI, looked up once, 8 s timeout); older Macs: port I/O `0x300` (`--no-mmio`) |
| Fan control | `F<n>Md` = 1 + `F<n>Tg` target, checked every cycle; ramps 250 RPM/s up, 80 RPM/s down |
| Temperatures | ~50 SMC sensors; in the tray only the needed ones are read every 2 s |
| CPU limit | `PROCFREQMAX` of the active power plan via `powrprof.dll` (`PowerWriteAC/DCValueIndex`), own thread |
| Turbo Boost | `PERFBOOSTMODE` of the active power plan (0 = off), original value restored on quit / after a crash |
| CPU power limit | PL1 / PL2 in the MMIO copy of the RAPL register (`MCHBAR + 0x59A0`, found via the ACPI MCFG table) through `inpoutx64`; layout checked first, only ever lowered, locked register left alone, restored on quit / after a crash, re-applied after sleep |
| CPU clock graph | PDH counters `Processor Frequency × % Processor Performance` (English names, any Windows language) |
| UI | Rust, egui on wgpu (DirectX 12); Segoe UI loaded from Windows |
| Tray digits | GDI `DrawTextW` in Segoe UI Bold, anti-aliased, with a thin outline |
| Single instance | named event `Local\WMFControl.QuitRequest` for a clean handover |
</details>

<details>
<summary><b>Files and command line</b></summary>

| File | Purpose |
|---|---|
| `%APPDATA%\WMF Control\config.json` | settings (+ `config.json.bak`); a `config.json` next to the exe makes it portable |
| `%APPDATA%\WMF Control\wmf-control.log` | log (+ `.log.1`) |
| `%APPDATA%\WMF Control\cpu-limit-state.json` | remembers an active CPU limit for crash recovery |
| `assets/` | icons (`icon.ico`, `icon_red.ico`, SVG sources, raw RGBA for the window / tray) |
| `docs/` | screenshots |

| Argument | Description |
|---|---|
| `--minimized`, `--tray` | start hidden in the tray |
| `--show` | always open the window |
| `--demo` | simulated SMC - no driver, never touches the hardware or the power plan |
| `--no-mmio` | legacy port I/O for Macs without T2 |
| `--dump` / `--selftest` | SMC key dump / write test into a text file (only while WMF Control is not running) |
| `--register-autostart` | re-create the Task Scheduler entry for the current path |
</details>

## Building

**Easiest:** double-click `create_exe.bat`. It offers to install Rust and the Visual Studio C++ Build Tools with
`winget` when they are missing, builds the release and puts `wmf-control.exe` + `inpoutx64.dll` into `dist\`.

```powershell
cargo build --release      # Rust + MSVC (Visual Studio Build Tools)
cargo test                 # logic tests against a simulated SMC (any platform)
```
The build embeds the manifest (*requireAdministrator*) and the icon, and copies `driver\inpoutx64.dll` next to the exe.
The same runs in GitHub Actions on every push (`.github/workflows/build.yml`).

## Slovensky

Okienkový program na **riadenie ventilátorov a tepelnú ochranu** Intel Macov s čipom Apple T2 vo Windowse (Boot Camp),
robený na MacBooku Pro 16" 2019 (A2141). S SMC komunikuje priamo - **bez macOS, bez HWiNFO**; *Ukončiť* vždy vráti
ventilátory systému a zruší limit CPU.

- **Smart nastavenie** - jedným klikom všetky ventilátory podľa teplejšieho z CPU / dGPU (62 → 93 °C), profil *Prediktívny*
- **Tepelná ochrana** vždy zapnutá: od 82 °C ventilátory zrýchľujú, pri 90 °C maximum, pri 92 °C okamžite všetky na maximum
- **Limit CPU** - pri 88 °C vypne turbo (zapne ho pod 84 °C), do 95 °C zníži frekvenciu až na 2000 MHz, aj limity pre konkrétne aplikácie
- **Turbo Boost** zapnúť / vypnúť
- **Obmedzenie príkonu CPU** vo wattoch s odhadom dosiahnuteľnej frekvencie (pod Boot Campom jediný spôsob, ako obmedziť CPU v rozsahu turba)
- profily **Adaptér / Batéria** s automatickým prepínaním, živé grafy teplôt, priemerných otáčok ventilátorov a frekvencie CPU
- teplota v ikone v lište, slovenčina / angličtina a modrá / červená téma priamo v hlavičke okna
- *X* okno iba skryje do lišty - vypína sa **pravým klikom na ikonu → Ukončiť**

Spustenie: hotové `wmf-control.exe` + `inpoutx64.dll` z GitHub Actions (*Actions → posledný beh → Artifacts*), spustiť
ako správca a stlačiť **Smart nastavenie**.

---

<sub>WMF Control — LCK Edition · MIT License (see <code>LICENSE</code>, which also keeps the notice of the original
WMF Control this project started from). Hardware access through InpOut32/64 (Highrez, see <code>driver/license.txt</code>).</sub>
