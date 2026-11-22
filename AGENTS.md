# KovaaK's Route 3 Telemetry & AI Coach Engine — Agent Handoff Guide (`AGENTS.md`)

> Read this document first when picking up development in a new harness (Codex / Claude Code / Cursor / Gemini CLI).
> Full engineering specification: [`docs/kovaaks_route3_ai_coach_telemetry_spec.md`](docs/kovaaks_route3_ai_coach_telemetry_spec.md)

---

## 1. Current Project Status (All 4 Milestones Implemented & Verified)

This project implements a strictly **read-only external memory (500Hz) + RawInput (1000Hz)** aiming telemetry, 3D target-plane projection, biomechanics solver, and native `eframe`/`egui` visualization desktop app for KovaaK's (`FPSAimTrainer-Win64-Shipping.exe`).

- **Milestone 1 (UE4 Attach, AOB Scan & Reflection Bootstrap)**: **DONE & LIVE-TESTED**
  - `src/process/attach.rs`: Read-only `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`.
  - `src/process/scanner.rs`: `.text` RIP-relative AOB scanner + static PE offline self-test.
  - `src/process/ue4_reflection.rs`: `FNamePool` decoding, chunked `GUObjectArray` scan, `UStruct::ChildProperties` -> `FField` walker, cached to `offsets_cache.json`.
  - `src/bin/dump_inspector.rs`: 10Hz live memory inspector + 1.0s 500Hz latency/jitter benchmark.
- **Milestone 2 (500Hz Memory Ring + 1000Hz RawInput + `.perf` Reconciliation)**: **DONE & LIVE-TESTED**
  - `src/collector/raw_input.rs`: Hidden `HWND_MESSAGE` thread (`RIDEV_INPUTSINK`) with lock-free atomic delta/LMB accumulator.
  - `src/collector/memory_sampler.rs`: `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + QPC clock. Uses `QpcClock` real monotonic ticks (`last_actor_scan_ticks`) every 500ms to refresh player/weapon/bot handles (`MetaGameState::Characters` fast path + `ULevel::Actors` fallback). Live single-tick read latency ~`45-49 μs`, avg jitter ~`0.03-0.08 ms`.
  - `src/collector/ring_buffer.rs`: Pre-allocated 60,000-frame (`120s @ 500Hz`) ring buffer.
  - `src/collector/perf_watcher.rs`: Native protobuf wire parser for KovaaK's `*.perf` + `Stats.csv` enrichment.
- **Milestone 3 (3D Projection & 6-Dimension Analytics Engine)**: **DONE & UNIT-TESTED**
  - `src/types.rs`: Canonical `WorldFrameSnapshot`, `BotSnapshot`, `OfficialPerfSummary`, `AiCoachSessionReport`.
  - `src/math/`: `projection_3d.rs` (UE4 left-handed ray-plane projection + `k-1` frame rollback on kill/teleport), `kinematics.rs` (Yaw `±180°` unwrapping, 5-pt Savitzky-Golay, LDLJ, FFT 8–25Hz tremor), `submovement.rs` (Meyer Primary Flick vs Micro-Correction).
  - `src/analytics/`: `heatmap.rs`, `flick_analyzer.rs`, `tracking_analyzer.rs`, `smoothness_analyzer.rs`, `reaction_analyzer.rs`, `switching_analyzer.rs`.
  - `src/exporter/ai_coach_schema.rs`: `analyze_session(frames, perf)`.
  - `tests/synthetic_replay_test.rs`: 3/3 synthetic trajectory unit tests passing (`test_target_plane_projection_left_hit_and_miss`, `test_flick_15deg_overshoot_2deg`, `test_sine_wave_tracking_180ms_lag`).
- **Milestone 4 (Native `egui` 6-Tab GUI & AI Coach Integration)**: **DONE & LIVE-TESTED**
  - `src/gui/mod.rs` & `src/gui/app.rs`: `eframe 0.28` (`glow` backend) native desktop window with 6 tabs:
    1. `1. Heatmap & Spatial`
    2. `2. 8-Way Polar & Matrix`
    3. `3. Reaction & Fitts's Law`
    4. `4. Switching, Mechanics & Fatigue`
    5. `5. Timeline & Inspector`
    6. `6. Cross-Session Progression`
  - Auto-sleeps (`InChallenge`, 500ms minimal overlay) when bots are active AND player camera/shots moved within `1.2s`; wakes up immediately to `IdleInMenu` on pause, round end, or Alt-Tab.
  - Live-captured rounds already exported in `output/sessions/2026-11-22/` with 0-error `.perf` reconciliation (e.g., `96/102`, `95/102`, `92/98` matching official shots/hits).

---

## 2. Environment, Toolchain & Build Gotchas (CRITICAL)

- **Rust Toolchain**:
  - Installed at `C:\Users\30603\.cargo\bin\cargo.exe` (`rustc 1.100.0`, `stable-x86_64-pc-windows-gnu`).
  - There is **NO MSVC (`cl.exe` / VS Build Tools)** on this machine; always use the `x86_64-pc-windows-gnu` toolchain.
  - Ensure `$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"` if `cargo` is not already in `PATH`.
- **Why `Cargo.lock` Must Be Preserved (`dlltool.exe` workaround)**:
  - Newer crates depending on `windows-link` (e.g. `parking_lot_core 0.9.12`, `libloading 0.8.9`, `webbrowser 1.2.7`, `arboard 3.7.0`, `home 0.5.12`) invoke `dlltool.exe` via raw `#[link(..., kind = "raw-dylib")]` or import libs, which fails under the minimal self-contained `gnu` toolchain.
  - **`Cargo.lock` pins working versions** (`parking_lot 0.12.3`, `parking_lot_core 0.9.10`, `libloading 0.8.5`, `webbrowser 1.0.2`, `arboard 3.4.1`, `home 0.5.9`), and `libshlwapi.a` was copied into the self-contained gnu lib folder.
  - **Do NOT run `cargo update` blindly** without verifying `cargo build --release --bin kovaaks-telemetry`.
- **Build & Test Commands**:
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo build --release --bin kovaaks-telemetry
  cargo build --release --bin dump-inspector
  cargo test --test synthetic_replay_test
  ```
- **Diagnostic CLI Commands** (note: `kovaaks-telemetry.exe` uses `#![windows_subsystem = "windows"]`, so stdout flags do not attach to a console unless run via `dump-inspector.exe` or modified):
  ```powershell
  .\target\release\dump-inspector.exe --once      # Attach to running KovaaK's & run 1.0s 500Hz read latency benchmark
  .\target\release\dump-inspector.exe --dump-sdk  # Rebuild offsets_cache.json from live game reflection
  ```

---

## 3. Verified KovaaK's Binary & UE4.26 Offsets

- **Game Binary**: `D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\Binaries\Win64\FPSAimTrainer-Win64-Shipping.exe`
- **Actual Engine Version**: `++UE4+Release-4.26` (uses `FNamePool` + `UStruct::ChildProperties` -> `FField` chain; `USTRUCT_SUPER_OFFSET = 0x40`, `USTRUCT_CHILD_PROPERTIES_OFFSET = 0x50`, `FFIELD_NEXT_OFFSET = 0x20`, `FFIELD_NAME_OFFSET = 0x28`, `FPROPERTY_OFFSET_INTERNAL = 0x4C`).
- **Verified Global RVAs** (from `scanner.rs` AOBs on current Nov 2026 build):
  - `GWorld` (`UWorld*`): `0x52A75C8` — AOB: `48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01`
  - `GNames` (`FNamePool`): `0x50F8400` — AOB: `48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D`
  - `GUObjectArray.ObjObjects`: `0x51706B8` — AOB: `48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1`
- **Verified Game-Specific Reflected Classes & Properties** (saved in `offsets_cache.json`):
  - `KovGameState_C` / `MetaGameState`: `Characters` (`+0x02F0`, `TArray<AMetaCharacter*>`, fast bot list)
  - `FPSCharacter_C` / `MetaCharacter`: `WeaponHandler` (`+0x05B8`), `CachedWeapons` (`+0x0940`), `DamageDone` (`+0x0A20`), `LastVelocity` (`+0x0C10`), `Health` (`+0x0E58`), `mCharacterProfileNative` (`+0x0610`, `maxHealth` at `+0x18`)
  - `BP_WeaponHandler_C` / `WeaponHandler`: `NativeWeapons` (`+0x0288`), `CurrentWeaponNum_` (`+0x0298`)
  - `WeaponParentActor`: `ShotsHitThisSession` (`+0x0288`), `ShotsFiredThisSession` (`+0x0290`), `DamageDoneThisSession` (`+0x02A8`)
  - `PlayerCameraManager`: `CameraCachePrivate` POV Location (`+0x1AF0`), Rotation (`+0x1AFC`), FOV (`+0x1B08`)
- **Official KovaaK's Output Directories**:
  - `D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances\*.perf`
  - `D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\stats\* Stats.csv`

---

## 4. Cross-Workspace Integration (`D:\Agent Workspace\AI Coach`)

This repo cooperates with the external `D:\Agent Workspace\AI Coach` workspace (not part of this git repo):
1. **Auto-Launch with KovaaK's**:
   - Steam Launch Options currently invoke `D:\Agent Workspace\AI Coach\recorder.py --launch %command%`.
   - `recorder.py` has `_ensure_route3_telemetry_running()`, which starts `d:\Agent Workspace\Kovaaks Telemetry\target\release\kovaaks-telemetry.exe` with `STARTUPINFO` (`SW_SHOWNORMAL = 1`) whenever KovaaK's starts.
   - `src/main.rs` also natively supports `--launch <exe> [args...]` and single-instance mutex protection (`Local\KovaaksRoute3TelemetryMutex`), plus `resolve_data_root()` so running from Steam's game working directory still reads `offsets_cache.json` and writes `output/sessions/` in this repo directory.
2. **AI Coach Briefing Integration**:
   - `D:\Agent Workspace\AI Coach\ac_brief.py` reads the latest matching JSON from `D:\Agent Workspace\Kovaaks Telemetry\output\sessions\**\*.json` via `_load_route3_telemetry_section()` and injects Section `4b. 3D 靶面空间遥测与生物力学诊断` into the coach brief.

---

## 5. Operational Notes & Known Edge Cases

- **Isolated Agent Sandboxes vs Interactive Desktop**: If an AI agent launches `kovaaks-telemetry.exe` from inside a sandboxed shell (`exebox-...` desktop), the GUI window will spawn on the invisible sandbox desktop AND hold `Local\KovaaksRoute3TelemetryMutex`, blocking the user from opening a visible window on their real desktop. Always ensure background sandbox instances are killed (`Stop-Process -Name kovaaks-telemetry`) before the user opens it from Explorer/Steam.
- **Historical Session Data Note**:
  - `output/sessions/2026-11-23/` contains 7 backfilled sessions reconstructed from `AI Coach` `.krun.gz` RawInput + `Stats.csv` + `.perf` (`coordinate_system = "backfilled_rawinput_only_no_3d_target_pos"`, so `u_norm/v_norm/r_norm` are `0.0`).
  - `output/sessions/2026-11-22/` contains real live-captured 500Hz Route 3 sessions with full 3D target-plane projections (`coordinate_system = "target_centric_normalized_radius_1"`).
  - `output/sessions/2026-11-21/ww5t_Voltaic_Slightly_Larger_Full60s.json` is a synthetic 142-shot demo file created during initial GUI testing.
- **Next Potential Improvements** (for future sessions):
  1. Investigate why a rapid restart or edge timing on `1wall_6targets_small_1795373050.json` recorded `57/64` telemetry shots vs `97/105` official shots (likely `perf_watcher` timing or `Stats.csv` written 1ms before `.perf` causing early drain, or late-frame `pending_completed_frames` interaction).
  2. Fix `timestamp_utc` formatting in `src/collector/perf_watcher.rs` (`.perf` field 3 stores epoch ms like `1795372149000` -> currently formatted as raw number string instead of ISO-8601 UTC string, affecting cross-session sort order vs backfilled ISO strings).
  3. Add dynamic `BotSnapshot` collision support for non-capsule targets (e.g. `SphereComponent` / `BoxComponent` / moving bots in tracking scenarios like `Smoothsphere` or `Pasu`) and verify `ShotsFiredThisSession` vs damage-tick counting for continuous beam/tracking weapons.
