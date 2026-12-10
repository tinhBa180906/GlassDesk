---
name: wgpu-liquid-glass
description: >-
  Enforces GlassDeck's wgpu DirectX 12 + DirectComposition rendering pipeline, Liquid Glass
  WGSL shaders (Dual-Kawase 0.5x blur, SDF squircle refraction, specular rim, WCAG AA
  adaptive contrast), glyphon Vietnamese/Emoji text, on-demand zero-idle GPU scheduling,
  and naga WGSL unit testing. Load whenever working in glassdeck-render or editing WGSL shaders.
---

# wgpu Liquid Glass Rendering Standards

This skill governs all GPU rendering, DirectComposition surface bridging, WGSL shaders, typography, and frame scheduling inside `crates/glassdeck-render`.

---

## 1. `wgpu` Backend & Feature Lock

In `Cargo.toml`, restrict `wgpu` strictly to DirectX 12 and WGSL to keep the release binary `<= 15 MB` and eliminate unused backends:

```toml
wgpu = { version = "...", default-features = false, features = ["dx12", "wgsl"] }
```

- **Allowed backend:** `wgpu::Backends::DX12` only.
- **Forbidden backends:** Vulkan (`vulkan`), OpenGL/GLES (`gles`), Metal (`metal`).
- No WebView2, Skia, or Electron rendering layers.

---

## 2. DirectComposition Alpha Surface & Click-Through

- Create `DesktopSurface` and `FocusOverlay` with `WS_EX_NOREDIRECTIONBITMAP`.
- Bind the `wgpu` DX12 swapchain to a DirectComposition visual tree (`IDCompositionDevice` -> `IDCompositionTarget` -> `IDCompositionVisual`) with `CompositeAlphaMode::PreMultiplied` (`DXGI_ALPHA_MODE_PREMULTIPLIED`).
- The DirectComposition/wgpu raw surface bridge is the **only** permitted `unsafe` code in `glassdeck-render` and MUST carry a `// SAFETY:` comment explaining window/visual lifetime guarantees.
- **Geometric Click-Through:** Hit-testing MUST be performed geometrically in `WM_NCHITTEST` against active tile, folder, and widget bounding rects — never via GPU-to-CPU pixel readback.

---

## 3. Liquid Glass Shader Pipeline (WGSL)

### 3.1 Wallpaper Texture Source (v1.0)
- Acquire the static desktop wallpaper path and monitor crop rect via `IDesktopWallpaper` and upload as a GPU texture on startup, monitor change, or `WM_SETTINGCHANGE` (`SPI_SETDESKWALLPAPER`).
- **v1.0 Exclusion:** Do NOT implement Live Wallpaper screen capture (`FR-GLS-04`).

### 3.2 Render Pass Order
1. **Wallpaper Crop Pass:** Sample the monitor's wallpaper region aligned to `rcWork` coordinates.
2. **Dual-Kawase Blur (`0.5x` Resolution):** Execute downsample + upsample Dual-Kawase blur passes into a half-resolution (`0.5x`) offscreen render target to minimize memory bandwidth.
3. **SDF Squircle & Refraction Pass:** Render rounded squircle tiles/widgets/modals using a signed distance field (SDF) with subtle edge refraction sampling the blurred backdrop.
4. **Pointer-Reactive Specular Rim:** Apply a lightweight specular rim highlight driven by pointer coordinates only while the cursor is hovering an interactive element.
5. **Adaptive Contrast (`luminance_sample.wgsl`):** Compute relative luminance behind foreground text/icons and dynamically select high-contrast foreground colors meeting **WCAG AA (`>= 4.5:1`)** contrast ratio.
6. **Typography (`glyphon` + `cosmic-text`):** Render UI labels, Notes, Clock, Calendar, and Weather text using `Segoe UI Variable` with full **Vietnamese diacritics** (precomposed and combining marks) and **Emoji** glyph fallback.

---

## 4. On-Demand Rendering & Power Suspension

GlassDeck MUST achieve **~0% GPU** and **< 0.5% CPU** when idle:

- **Idle Sleep:** When no animation or interaction is active, do NOT spin a continuous `RedrawRequested` loop. Sleep in the Win32 `GetMessageW` loop and submit zero GPU command buffers.
- **Spring Physics Motion:** Drive folder expansion, drag reordering, and hover transitions with critically damped / spring physics at the monitor's refresh rate (`60–144 FPS`).
- **Automatic Stop Condition:** Stop scheduling frames immediately once every active spring's velocity `< 0.01` and displacement is within epsilon of target.
- **Mandatory Suspension Triggers:** Pause all animations and skip frame submission when:
  1. A fullscreen game or D3D exclusive app is active (`SHQueryUserNotificationState` returns `QUNS_BUSY` or `QUNS_RUNNING_D3D_FULL_SCREEN`).
  2. Windows Battery Saver is enabled (`GetSystemPowerStatus().SystemStatusFlag == 1`).
  3. The Windows session is locked (`WTS_SESSION_LOCK`).

---

## 5. Mandatory `naga` WGSL Validation Tests

Every `.wgsl` shader file in `crates/glassdeck-render` MUST be validated in headless `cargo test` using `naga`:
- Parse each shader with `naga::front::wgsl::parse_str`.
- Validate the resulting module with `naga::valid::Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module)`.
- Tests MUST pass in CI and local headless runs without requiring a physical DX12 GPU.
