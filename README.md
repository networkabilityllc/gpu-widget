# NVIDIA GPU Widget

A small, standalone Windows 10/11 desktop GPU monitor written in Rust using egui/eframe and nvml-wrapper.

## What it displays

- NVIDIA GPU name, driver version and CUDA driver compatibility version
- GPU utilization percentage
- Allocated VRAM percentage and used/total memory in MiB and GiB
- GPU temperature in Celsius
- Current power consumption and enforced power limit
- Fan 0 speed as a percentage, when supported
- Current performance state (P0–P15)
- A 60-second history graph of GPU and VRAM utilization
- The five programs using the most GPU time and VRAM, on hover
- One-second telemetry polling on a separate thread

This is a read-only monitoring application. It does not change fan speeds, power limits, clocks, GPU settings or drivers. It does not invoke nvidia-smi or PowerShell at runtime.

## Build on Windows

Prerequisites: a 64-bit Windows PC, the Rust stable MSVC toolchain, Microsoft C++ Build Tools (Desktop development with C++), and a current NVIDIA driver for live telemetry. The NVIDIA CUDA Toolkit is not required.

Open PowerShell in the extracted project directory (the folder containing Cargo.toml), and run:

```powershell
cargo run --release
```

The first build downloads the Rust dependencies and may take several minutes. The executable is created in `target\release\gpu-widget.exe`.

To build an executable to share with others, run this instead:

```powershell
.\build-release.ps1
```

A normal build embeds source paths that include your Windows username. The script replaces them, checks the result, and puts the executable in `target\dist\release\gpu-widget.exe`.

Debug build with a console for diagnostics:

```powershell
cargo run
```

Preview without NVIDIA hardware:

```powershell
cargo run --release -- --demo
```

Demo mode explicitly labels its simulated data. It never silently substitutes example data when the NVIDIA driver is missing.

Run the included unit tests:

```powershell
cargo test
```

## Using the widget

- Drag the header to reposition the window.
- Hover over the **i** icon beside GPU or VRAM utilization to see its top five users. Processes of the same program are grouped, with their number in brackets. The data comes from Windows performance counters and is only sampled while a panel is open. VRAM is each program's local usage, which can be much lower than Task Manager's "Dedicated GPU memory" because that figure counts shared memory more than once. Driver and system memory is not listed, so the programs do not add up to the total.
- Drag the grip in the bottom-right corner to resize from 85% to 300%. The aspect ratio is locked and the size is saved; **SET** has a slider for the same setting.
- Select **SET** for appearance settings, GPU selection (when multiple GPUs are detected), and optional launch at sign-in.
- Minimize with **–**; restore via the taskbar or the notification-area icon's **Show GPU widget** menu.
- Exit with **×** or the notification-area menu.
- Widget size, opacity, always-on-top mode and selected GPU are saved using eframe's local persistence; eframe also restores the window position.
- The startup checkbox is off by default. It manages only this application's entry under the current user's Windows Run registry key. If you want startup, first move the executable to a permanent folder; reenabling the setting after moving it updates the path.
- No administrative privileges are normally needed for GPU telemetry or the application's per-user startup setting.

NVML metrics unsupported by a GPU or driver display as unavailable rather than zero. A disconnected driver triggers an automatic retry, and a failed or stale sample clears the displayed measurements.

The temperature turns yellow within 10°C of the maximum operating temperature reported by the GPU, and red at or above it (85°C is assumed if none is reported). These colors are visual cues, not hardware protection. The VRAM bar turns amber at 90% and red at 97%, since models that do not fit in VRAM spill into slower system memory. The power bar uses the driver's reported enforced limit when available; fan percentage is for fan 0 rather than an average of all fans. The displayed CUDA version describes driver compatibility, not the separately installed CUDA Toolkit version.

## Source layout

- `src/main.rs`: dashboard drawing, settings, application lifecycle.
- `src/telemetry.rs`: NVIDIA driver loading, background telemetry polling, demo values, and unit tests.
- `src/processes.rs`: per-process GPU and VRAM use from Windows performance counters.
- `src/windows_integration.rs`: system tray, per-user launch at sign-in, and native window opacity.
- `src/app_icon.rs`: loads the shared icon for the window and system tray.
- `gpu-widget-clean.ico`: application icon, embedded in the executable by `build.rs`.
- `build-release.ps1`: builds an executable without personal paths.
- `Cargo.toml`: direct dependencies and release build profile.

## v0.2.1 changelog

- Add a corner grip for resizing, and raise the maximum size from 175% to 300%.
- Add a 60-second GPU and VRAM history graph. Missing samples appear as gaps.
- Color the VRAM bar as memory fills.
- Base the temperature colors on the GPU's own maximum operating temperature instead of fixed values.
- Add info icons that list the top five GPU and VRAM users.
- Add an application icon for the executable, window and system tray.
- Add a script that builds an executable without personal paths.
- Always show the newest sample, aged from when it was read. Previously an old sample could briefly appear as live after the window stopped redrawing.

## v0.1.1 changelog and validation status

- Use the actual GPU index reported by NVML in the multi-GPU selector, eliminating the unused Sample.index compiler warning.
- The dashboard appearance, telemetry collection and Windows integration are unchanged.

Version 0.1.0 was successfully built and run on Windows 11 with an RTX 5060 Ti. Live telemetry matched nvidia-smi under idle and Ollama workloads; scaling, translucency, always-on-top, tray restore, direct executable launch and setting persistence were verified. Startup at sign-in was not tested.

Version 0.1.1 and the 0.2.1 changes above have since been built and run on the same system, with live telemetry again matching nvidia-smi. `Cargo.lock` is included for reproducible dependency versions; no compiled executable is included.

In particular, native translucency can depend on the Windows graphics/desktop compositor combination. The widget defaults to full opacity; the control attempts a standard Windows layered-window attribute and resets to 100% if the API reports an error. If a lower-opacity setting causes a black or unreadable surface, exit the widget and relaunch it with `--reset-appearance` (for instance, `cargo run --release -- --reset-appearance`).

References for the libraries and relevant interfaces:

- https://docs.rs/eframe/0.31.1/eframe/
- https://docs.rs/nvml-wrapper/0.13.0/nvml_wrapper/
- https://docs.rs/tray-icon/0.20.1/tray_icon/

## License

Released under the [MIT License](LICENSE).

Version 0.2.1 includes a custom icon, covered by the same license.
