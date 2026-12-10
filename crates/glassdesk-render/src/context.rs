//! `wgpu` DirectX 12 device context and DirectComposition visual surface binding.
//!
//! This module is the SOLE permitted location for `unsafe` code inside `glassdesk-render`,
//! strictly scoped to binding an opaque `IDCompositionVisual*` pointer (`ADR-002`).

use std::ffi::c_void;
use std::future::Future;
use std::task::{Context, Poll, Waker};

use glassdesk_core::DomainError;

/// Summary metadata for the active DirectX 12 GPU adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderAdapterInfo {
    /// Human-readable GPU adapter name.
    pub name: String,
    /// Active graphics backend (strictly `"Dx12"`).
    pub backend: String,
    /// Adapter classification (e.g., `"IntegratedGpu"`, `"DiscreteGpu"`, `"Cpu"`).
    pub device_type: String,
    /// GPU driver identifier / version string.
    pub driver: String,
}

/// Shared DirectX 12 `wgpu` instance, adapter, logical device, and command queue.
#[derive(Debug)]
pub struct RenderContext {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_info: RenderAdapterInfo,
}

impl RenderContext {
    /// Initializes a DirectX 12 `wgpu` rendering context (`Backends::DX12` only).
    ///
    /// Prefers `PowerPreference::LowPower` for battery-efficient desktop overlay operation,
    /// falling back to the default DX12 adapter if no low-power adapter is reported.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if no DX12 adapter is found or logical device creation fails.
    pub fn new_dx12() -> Result<Self, DomainError> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..Default::default()
        });

        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .or_else(|_| {
            block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::None,
                compatible_surface: None,
                force_fallback_adapter: false,
            }))
        })
        .map_err(|err| DomainError::Platform(format!("failed to acquire DX12 adapter: {err}")))?;

        let raw_info = adapter.get_info();
        let adapter_info = RenderAdapterInfo {
            name: raw_info.name,
            backend: format!("{:?}", raw_info.backend),
            device_type: format!("{:?}", raw_info.device_type),
            driver: if raw_info.driver_info.is_empty() {
                raw_info.driver
            } else {
                format!("{} ({})", raw_info.driver, raw_info.driver_info)
            },
        };

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("glassdesk-dx12-device"),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|err| DomainError::Platform(format!("failed to create DX12 device: {err}")))?;

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            adapter_info,
        })
    }

    /// Returns a reference to the `wgpu` logical device.
    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns a reference to the `wgpu` command queue.
    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Returns metadata describing the active DX12 GPU adapter.
    #[must_use]
    pub fn adapter_info(&self) -> &RenderAdapterInfo {
        &self.adapter_info
    }
}

/// DirectComposition-bound `wgpu` swapchain surface configured for pre-multiplied alpha presentation.
///
/// # Lifetime Contract
/// The caller MUST drop [`CompositionSurface`] strictly BEFORE dropping the owning
/// `DesktopSurfaceWindow` whose `IDCompositionVisual*` pointer was passed at creation time.
/// After initial creation or [`Self::resize`], the caller MUST invoke
/// `DesktopSurfaceWindow::commit_composition()` so DWM latches the bound swapchain.
#[derive(Debug)]
pub struct CompositionSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl CompositionSurface {
    /// Binds a DX12 `wgpu` swapchain to a borrowed DirectComposition `IDCompositionVisual*` pointer.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `visual_ptr` is null or dimensions are zero, or
    /// [`DomainError::Platform`] if surface creation or capability negotiation fails.
    pub fn create_for_dcomp_visual(
        ctx: &RenderContext,
        visual_ptr: *mut c_void,
        width: u32,
        height: u32,
    ) -> Result<Self, DomainError> {
        if visual_ptr.is_null() {
            return Err(DomainError::Validation(
                "DirectComposition visual_ptr must not be null".into(),
            ));
        }

        if width == 0 || height == 0 {
            return Err(DomainError::Validation(
                "CompositionSurface width and height must be at least 1".into(),
            ));
        }

        // SAFETY: `visual_ptr` was checked non-null and is a valid `IDCompositionVisual*` borrowed
        // from the caller's `DesktopSurfaceWindow`. The caller upholds the documented drop-order
        // contract that `CompositionSurface` is dropped strictly before the owning window/visual.
        let surface = unsafe {
            ctx.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(visual_ptr))
        }
        .map_err(|err| {
            DomainError::Platform(format!(
                "wgpu create_surface_unsafe(CompositionVisual) failed: {err}"
            ))
        })?;

        let caps = surface.get_capabilities(&ctx.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|&f| f == wgpu::TextureFormat::Bgra8UnormSrgb)
            .or_else(|| {
                caps.formats
                    .iter()
                    .copied()
                    .find(|&f| f == wgpu::TextureFormat::Bgra8Unorm)
            })
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| {
                DomainError::Platform(
                    "DX12 CompositionVisual surface reported no supported texture formats".into(),
                )
            })?;

        let alpha_mode = if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            let fallback = caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto);
            tracing::warn!(
                ?fallback,
                "CompositeAlphaMode::PreMultiplied unavailable; falling back"
            );
            fallback
        };

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };

        surface.configure(&ctx.device, &config);

        Ok(Self { surface, config })
    }

    /// Returns the configured surface width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.config.width
    }

    /// Returns the configured surface height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.config.height
    }

    /// Returns the configured swapchain [`wgpu::TextureFormat`].
    #[must_use]
    pub const fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// Returns the active [`wgpu::CompositeAlphaMode`].
    #[must_use]
    pub const fn alpha_mode(&self) -> wgpu::CompositeAlphaMode {
        self.config.alpha_mode
    }

    /// Reconfigures the swapchain dimensions; caller MUST call `commit_composition()` afterwards.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `width == 0 || height == 0`.
    pub fn resize(
        &mut self,
        ctx: &RenderContext,
        width: u32,
        height: u32,
    ) -> Result<(), DomainError> {
        if width == 0 || height == 0 {
            return Err(DomainError::Validation(
                "CompositionSurface resize dimensions must be at least 1".into(),
            ));
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&ctx.device, &self.config);
        Ok(())
    }

    /// Acquires the next swapchain frame, reconfiguring once on `Lost` or `Outdated`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if frame acquisition fails after recovery.
    pub fn acquire_frame(&self, ctx: &RenderContext) -> Result<wgpu::SurfaceTexture, DomainError> {
        match self.surface.get_current_texture() {
            Ok(frame) => Ok(frame),
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&ctx.device, &self.config);
                self.surface.get_current_texture().map_err(|err| {
                    DomainError::Platform(format!(
                        "failed to acquire DX12 frame after surface reconfigure: {err}"
                    ))
                })
            }
            Err(err) => Err(DomainError::Platform(format!(
                "failed to acquire DX12 swapchain frame: {err}"
            ))),
        }
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}
