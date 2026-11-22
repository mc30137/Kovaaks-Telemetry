# KovaaK's Route 3 Aim Telemetry & AI Coach Engine

External, strictly read-only **500Hz UE4 Memory + 1000Hz Win32 RawInput** aiming telemetry collector, 3D target-plane biomechanics solver, and native `eframe`/`egui` desktop visualization dashboard for KovaaK's (`FPSAimTrainer-Win64-Shipping.exe`).

See [`AGENTS.md`](AGENTS.md) for full architecture, build instructions, verified UE4.26 offsets, and handoff notes, and [`docs/kovaaks_route3_ai_coach_telemetry_spec.md`](docs/kovaaks_route3_ai_coach_telemetry_spec.md) for the original specification.

## Quick Start

### Build (Windows GNU Toolchain)
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release --bin kovaaks-telemetry
cargo build --release --bin dump-inspector
```

### Run Unit Tests
```powershell
cargo test --test synthetic_replay_test
```

### Usage
- **Desktop GUI + 500Hz Collector**: Run `target\release\kovaaks-telemetry.exe` (automatically launches alongside KovaaK's when configured via `D:\Agent Workspace\AI Coach\recorder.py`, or directly via Steam Launch Options `"...\kovaaks-telemetry.exe" --launch %command%`).
- **Live Memory Inspector**: While KovaaK's is in a scenario, run `target\release\dump-inspector.exe` (or `--once` for snapshot + 500Hz latency benchmark).
