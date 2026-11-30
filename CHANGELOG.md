# Changelog

WMF-LCK versions. A tag `vX.Y.Z` builds the exe and publishes a GitHub Release with the notes below.

## v1.6.0

- **CPU power limit in watts** (10-45 W) with presets *Battery 10 W*, *Quiet 15 W*, *Balanced 20 W*, *Performance 30 W*,
  *TDP 45 W* and *Apple (no limit)*, plus an estimate of the reachable clock (all cores / one core).
- **Own power limit on battery** - *Quiet 15 W* by default, or the same as on AC power.
- **Thermal CPU limit in watts**: 45 W at 88 °C down to 15 W at 95 °C instead of switching Turbo Boost off
  (falls back to Turbo off + clock cap when the power register is not available).
- **Limits per application in watts** (e.g. `game.exe → 20 W`) with the clock estimate.
- **Live CPU power** (W) in the *Live values* graphs and the *CPU limit* tab, next to the CPU clock.
- **Tray menu**: CPU power presets for the current power source and a Turbo Boost switch.
- The window restarts itself when the graphics device is lost during sleep (it used to disappear).
- The power limit is re-applied after sleep (the firmware clears it).
- Header shows *WMF-LCK v1.6.0*.

## v1.5.0

- Redesign in the style of [gpu-undervolt](https://github.com/Lacin0o/gpu-undervolt): blue / red accent, EN / SK,
  fan gauges, live graphs, profiles card, console.
- *CPU limit* tab: Turbo Boost on / off, thermal CPU limit, limits per application.
- Max CPU / dGPU sensor and *Smart Setup*, temperature digits in the tray, thermal guard in every profile.
- Adapter / battery profiles, prediction *Gentle / Balanced / Aggressive*, self-healing watchdog, size-capped log.
