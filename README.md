<p align="center">
  <img src="assets/icon.png" width="96" alt="WMF Control icon">
</p>

<h1 align="center">WMF Control — LCK Edition</h1>

<p align="center">
  <b>Fan control, thermal protection, CPU power limit and live monitoring for Intel Macs with Apple T2 under Boot Camp</b><br>
  made on a MacBook Pro 16" 2019 (i9-9980HK) · direct SMC access · EN / SK · blue / red theme
</p>

<p align="center">
  <a href="https://github.com/Lacin0o/WMF-LCK/releases/latest"><img src="https://img.shields.io/github/v/release/Lacin0o/WMF-LCK?label=download&color=46bdf7" alt="Latest release"></a>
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
and a thermal guard. On top of that it controls the CPU: **Turbo Boost on / off**, a **power limit in watts** (own one on
battery) and an automatic **thermal CPU limit** that lowers the power when even the fans at maximum are not enough.
**No macOS, no HWiNFO, nothing flashed**: *Quit* always hands the fans back to the SMC and removes every CPU limit.

> The goal: quiet when idle, and **never anywhere near 98 °C** under load - the CPU and the dGPU of a MacBook Pro 16"
> share the heat pipes, so the fans follow whichever chip is hotter.

---

## Contents
- [What you get](#what-you-get)
- [Screenshots](#screenshots)
- [Thermal protection](#thermal-protection)
- [CPU power limit and Turbo Boost](#cpu-power-limit-and-turbo-boost)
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
| ⚡ **CPU power limit** | caps the CPU at 10-45 W with presets (*Battery 10 W* … *TDP 45 W*), separately on AC power and on battery, with an estimate of the reachable clock - cooler and quieter, everyday speed barely changes |
| 🚀 **Turbo Boost** | on / off switch; off = the CPU stays at its base clock (2.4 GHz on the i9-9980HK) |
| 🧊 **Thermal CPU limit** | last line of defence: from 88 °C the CPU power goes down step by step, 45 W → 15 W at 95 °C; optional power limits per application |
| 🔮 **Prediction** | *Gentle / Balanced / Aggressive* add up to +10 / +14 / +18 °C to the curve input as soon as the CPU power rises - the fans start before the heat arrives |
| 🔌🔋 **Profiles adapter / battery** | own profile and curves on battery, switched automatically when the adapter is (un)plugged |
| 📈 **Live values** | graphs of CPU and dGPU temperature, the **average speed of both fans**, the **average CPU clock** and the **CPU power** (W), next to the *Profiles* card |
| 🗂️ **Tray** | temperature digits (CPU, dGPU or the hotter one) in Segoe UI, colour coded; the menu switches fan profiles, **CPU power presets** and **Turbo Boost**; *X* only hides the window |
| 🛟 **Self-healing** | fan control re-asserted every 20 s and after sleep, power limit re-applied after sleep, automatic restart when the window or the fan worker crashes, settings with backup, size-capped log |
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
    B --> C["3 · Thermal CPU limit<br/>88 °C 45 W<br/>95 °C 15 W"]
```

| Temperature | Fans | CPU |
|---|---|---|
| below 62 °C | minimum (curve) | no limit |
| 62 → 93 °C | follow the curve (+ prediction under load) | no limit |
| from 82 °C | **thermal guard**: minimum speed rises - also in *Auto* / *Silent* | no limit |
| 88 °C | ↑ | **thermal CPU limit**: max 45 W (≈ 2.9 GHz all cores), released below 84 °C |
| 90 °C | maximum | ≈ 36 W ↓ |
| 92 °C | **all fans at maximum at once** (released below 84 °C) | ≈ 28 W ↓ |
| 95 °C | maximum | **15 W** (≈ 1.6 GHz all cores) |

- Only freshly read values count. Impossible readings are ignored, a single jump of more than 20 °C has to be confirmed
  by the next reading - one garbage value from the SMC can neither spin the fans up nor slow them down.
- All thresholds of the thermal CPU limit are adjustable in the *CPU limit* tab; the fan curve with *Edit curve*.
- Without access to the power register the thermal limit falls back to *Turbo off* at 88 °C and a clock cap down to
  2.0 GHz at 95 °C.

**Profiles**

| Profile | Fans |
|---|---|
| Auto | the SMC decides, like in macOS; the guard steps in only when the SMC is too slow |
| **Predictive** | your curves + prediction |
| Silent | minimum until the guard steps in |
| Full Blast | everything at maximum |

## CPU power limit and Turbo Boost

The *CPU limit* tab caps how many **watts** the processor may draw. It still boosts as high as it can - a single core
reaches the full 5 GHz already at ~25 W - it just never draws more than the limit. Heavy work runs a bit slower,
everyday work barely changes, and the Mac stays much cooler and quieter.

| Preset | Power | All cores loaded | One core |
|---|---|---|---|
| Battery | 10 W | ≈ 1.1 GHz | ≈ 3.1 GHz |
| Quiet | 15 W | ≈ 1.6 GHz | ≈ 4.1 GHz |
| Balanced | 20 W | ≈ 1.9 GHz | ≈ 4.6 GHz |
| Performance | 30 W | ≈ 2.4 GHz | 5.0 GHz |
| TDP | 45 W | ≈ 2.9 GHz | 5.0 GHz |
| Apple (no limit) | Apple's own limits: up to ~80 W briefly, ~55-65 W sustained | ≈ 3.2-3.9 GHz | 5.0 GHz |

- The slider goes from 10 to 45 W (45 W = Intel's TDP of the i9-9980HK); the last notch means WMF sets no limit at all.
- **On battery** a separate preset applies - *Quiet 15 W* by default, or *Same as AC*. Switching is automatic.
- The current CPU power and clock are shown in the tab and as a graph in *Live values*, so you can see the limit hold.
- Thermal and application limits are in watts too; the lowest of all limits wins.
- The clock values are an estimate (the card shows it live for every position); they match published measurements
  of the i9-9980HK at 55 and 83 W.
- **Turbo Boost off** keeps the CPU at its base clock regardless of the power limit.
- The header shows a yellow pill while a limit is active: *CPU max 15 W*, *Turbo off*, *CPU limit 2200 MHz*.

> **Why watts and not GHz?** Under Boot Camp, Windows drives the CPU through the old ACPI P-states, where the whole
> turbo range (2.4 → 5.0 GHz) is one single state - Windows can only switch turbo on or off, a cap like "max 3.0 GHz"
> is silently ignored. Check your Mac in PowerShell:
> ```powershell
> Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-Kernel-Processor-Power'; Id=55} -MaxEvents 1 | Format-List Message
> ```
> *Performance state type: ACPI Performance (P) / Throttle (T) States* = no clock caps inside the turbo range.
> A power limit is enforced by the CPU itself, so it works anyway.

## Quick start

**Download:** [**Releases → latest**](https://github.com/Lacin0o/WMF-LCK/releases/latest) → `WMF-LCK-vX.Y.Z.zip`
(exe + `inpoutx64.dll`). Development builds of every push: *Actions → latest run → Artifacts → wmf-control-windows*.
The exe is unsigned, so SmartScreen may complain - build it yourself from source if in doubt. What changed: [CHANGELOG](CHANGELOG.md).

1. Extract both files into one folder, e.g. `%LOCALAPPDATA%\Programs\WMF Control`.
2. Run `wmf-control.exe` and confirm UAC (the SMC and the power limit need administrator rights).
3. Press **Smart Setup** - done. Optionally switch on *Start with Windows* (Task Scheduler, no UAC prompt at logon) and
   *Start hidden in tray*, and pick a power preset in the *CPU limit* tab.

**Update:** tray icon → *Quit*, overwrite both files, start again. Settings stay in `%APPDATA%\WMF Control\`.

## How to

<details>
<summary><b>Tune the fans</b></summary>

1. *Smart Setup* is a good start: every fan on *Max CPU / dGPU 62 → 93 °C*, profile *Predictive*, prediction *Balanced*.
2. Too loud at light load → raise the first value of the curve (*Edit curve*) or set prediction to *Gentle*.
3. Too hot under load → lower the second value, set prediction to *Aggressive*, or lower the CPU power limit.
4. A fan can also run at a constant speed or stay on *Auto* (the SMC decides) - per fan, per profile.
</details>

<details>
<summary><b>Adapter and battery</b></summary>

- *Profiles* card → **Switch with power source** on. The battery set starts as a copy of the adapter settings.
- *Edit* next to *Adapter* / *Battery* chooses which set the *Fans* tab shows; the pills in the header show what is
  active right now.
- Typical: adapter = *Predictive*, battery = *Silent* - the thermal guard and the CPU limits protect both.
</details>

<details>
<summary><b>CPU limit tab</b></summary>

- **Turbo Boost** switch: off = the CPU stays at its base clock. A note next to it says when the thermal limit or an
  application limit has switched it off for the moment.
- **CPU power limit**: the slider or one of the presets for AC power, a second row of presets for battery
  (see [above](#cpu-power-limit-and-turbo-boost)). The same presets are in the tray menu.
- **Thermal CPU limit** (on by default): start 88 °C / 45 W, end 95 °C / 15 W - all adjustable, each with the clock estimate.
- **Limit per application**: type the exe name (Task Manager → *Details*) and a power, e.g. `game.exe → 20 W`. While that
  app is in the foreground the CPU does not draw more. The lowest of all limits wins.
</details>

<details>
<summary><b>Tray</b></summary>

- *Tray icon*: *Fan* (icon) or *CPU* / *dGPU* / *Max* as digits - green below 65 °C, amber to 82 °C, red above.
- The tooltip shows the profile, temperatures and fan speeds; the menu switches profiles and quits.
- Closing the window (*X*, Alt+F4) only hides it. **Quit = right click on the tray icon → Quit** - fans back to the SMC,
  every CPU limit removed.
</details>

## Safety and recovery

| Situation | What happens |
|---|---|
| **Quit** (tray) | every fan back to SMC automatic control; Turbo Boost, clock and power limit back to the original values |
| A new copy is started | it asks the running one to quit by itself (fans, CPU limits and tray icon cleaned up); terminated only after 6 s |
| Sleep / resume | detected; the SMC connection is checked, every fan target written again, the power limit re-applied (the firmware clears it during sleep) |
| Window crashes after sleep | the graphics device can get lost during sleep; the program hands everything back and restarts itself in the same window state (at most once per 2 minutes) |
| SMC silently drops forced mode | checked every cycle, re-written every 20 s - logged as *SMC dropped forced mode* |
| Fan worker or window stops responding | the watchdog restarts the program (logged) |
| Crash or *End task* with a CPU limit active | every limit is removed on the next start (`cpu-limit-state.json`, `power-limit-state.json`) |
| Power register not recognised or locked | nothing is written; the card says why |
| Damaged `config.json` | restored from `config.json.bak`, the damaged file kept as `.broken` |
| A curve sensor disappears | that fan goes to maximum (fail-safe) |
| Logs | `%APPDATA%\WMF Control\wmf-control.log`, rotated at 4 MB, never more than ~8 MB |

> ⚠️ `inpoutx64.dll` gives programs on this PC access to physical memory - that is why Windows blocks it while
> *Memory Integrity* (Core isolation) is on. Turning it off for WMF Control is a conscious trade-off. Fan control and the
> power limit write to the hardware of your Mac; use at your own risk.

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
| CPU power limit | PL1 / PL2 in the MMIO copy of the RAPL register (`MCHBAR + 0x59A0`, MCHBAR found via the ACPI MCFG table) through `inpoutx64`. Apple leaves this copy empty and only programs the MSR; the CPU enforces the lower of the two. Unit register checked first, firmware values never raised, a locked register left alone |
| Turbo Boost | `PERFBOOSTMODE` of the active power plan (0 = off) via `powrprof.dll`, own thread |
| Fallback without the power register | `PROCFREQMAX` of the active power plan + Turbo Boost off (ACPI P-states can't cap inside the turbo range, see above) |
| CPU power reading | SMC key `PCPT` (CPU package), shown live and in the graph |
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
| `%APPDATA%\WMF Control\cpu-limit-state.json` | remembers changed power plan values (clock limit, Turbo) for crash recovery |
| `%APPDATA%\WMF Control\power-limit-state.json` | remembers an active power limit for crash recovery |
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

<details>
<summary><b>Releases</b></summary>

Versions are numbered together in [CHANGELOG.md](CHANGELOG.md). Bump `version` in `Cargo.toml`, add a `## vX.Y.Z`
section to the changelog, then push a tag:

```powershell
git tag v1.6.0
git push origin v1.6.0
```
GitHub Actions builds the exe, checks that the tag matches `Cargo.toml` and publishes a release with
`WMF-LCK-vX.Y.Z.zip` and the changelog section as notes.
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

Okienkový program na **riadenie ventilátorov, tepelnú ochranu a obmedzenie príkonu CPU** Intel Macov s čipom Apple T2
vo Windowse (Boot Camp), robený na MacBooku Pro 16" 2019 (A2141, i9-9980HK). S SMC komunikuje priamo - **bez macOS,
bez HWiNFO**; *Ukončiť* vždy vráti ventilátory systému a zruší všetky obmedzenia CPU.

- **Smart nastavenie** - jedným klikom všetky ventilátory podľa teplejšieho z CPU / dGPU (62 → 93 °C), profil *Prediktívny*
- **Tepelná ochrana** vždy zapnutá: od 82 °C ventilátory zrýchľujú, pri 90 °C maximum, pri 92 °C okamžite všetky na maximum
- **Obmedzenie príkonu CPU** 10-45 W s predvoľbami *Batéria 10 W*, *Tichý 15 W*, *Vyvážený 20 W*, *Výkon 30 W*, *TDP 45 W*
  a odhadom dosiahnuteľnej frekvencie - CPU stále boostuje, len nikdy nad nastavený príkon; úplne vpravo platia limity Apple
- **vlastný príkon na batérii** (predvolene *Tichý 15 W*), prepína sa automaticky
- **Turbo Boost** zapnúť / vypnúť (vypnutý = najviac základná frekvencia 2.4 GHz)
- **Tepelný limit CPU** vo wattoch - od 88 °C postupne znižuje príkon, 45 W → 15 W pri 95 °C; aj limity príkonu pre
  konkrétne aplikácie (napr. `hra.exe → 20 W`)
- živý **príkon CPU** (W) aj frekvencia v grafoch, predvoľby príkonu a Turbo aj v menu ikony v lište
- profily **Adaptér / Batéria** s automatickým prepínaním, živé grafy teplôt, priemerných otáčok ventilátorov a frekvencie CPU
- teplota v ikone v lište, slovenčina / angličtina a modrá / červená téma priamo v hlavičke okna
- po prebudení zo spánku sa obmedzenie príkonu nastaví znova; ak okno po spánku spadne, program sa sám znova spustí
- *X* okno iba skryje do lišty - vypína sa **pravým klikom na ikonu → Ukončiť**

**Prečo watty a nie GHz?** Pod Boot Campom Windows ovláda procesor cez staré ACPI P-stavy, kde je celé turbo
(2.4 → 5.0 GHz) jediný stav - Windows vie turbo len zapnúť alebo vypnúť, strop typu „max 3.0 GHz“ ignoruje.
Obmedzenie príkonu si stráži priamo procesor, preto funguje.

Spustenie: hotový zip z [**Releases**](https://github.com/Lacin0o/WMF-LCK/releases/latest) (`wmf-control.exe` +
`inpoutx64.dll`), spustiť ako správca a stlačiť **Smart nastavenie**. Zmeny po verziách: [CHANGELOG](CHANGELOG.md).

---

<sub>WMF Control — LCK Edition · MIT License (see <code>LICENSE</code>, which also keeps the notice of the original
WMF Control this project started from). Hardware access through InpOut32/64 (Highrez, see <code>driver/license.txt</code>).</sub>
