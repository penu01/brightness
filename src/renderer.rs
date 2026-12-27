use eframe::egui_wgpu::{WgpuConfiguration, WgpuSetupCreateNew};
use glutin::display::{with_angle_backend, AngleBackend};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const DX12_MAX_NON_SAMPLER_BINDINGS: u32 = 4096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderBackend {
    OpenGl,
    Dx12,
    Dx11,
    Dx9,
}

impl RenderBackend {
    pub const FALLBACK_ORDER: [Self; 4] = [Self::Dx11, Self::OpenGl, Self::Dx12, Self::Dx9];

    pub fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "--compat" | "--dx12" => Some(Self::Dx12),
            "--dx11" => Some(Self::Dx11),
            "--dx9" => Some(Self::Dx9),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenGl => "OpenGL",
            Self::Dx12 => "Direct3D 12",
            Self::Dx11 => "Direct3D 11",
            Self::Dx9 => "Direct3D 9",
        }
    }

    pub fn run(
        self,
        app_name: &str,
        mut options: eframe::NativeOptions,
        create_app: eframe::AppCreator<'_>,
    ) -> eframe::Result {
        options.renderer = eframe::Renderer::Glow;
        match self {
            Self::OpenGl => eframe::run_native(app_name, options, create_app),
            Self::Dx12 => {
                options.renderer = eframe::Renderer::Wgpu;
                let mut setup = WgpuSetupCreateNew {
                    instance_descriptor: wgpu::InstanceDescriptor {
                        backends: wgpu::Backends::DX12,
                        ..Default::default()
                    },
                    power_preference: wgpu::PowerPreference::LowPower,
                    ..Default::default()
                };
                let default_device_descriptor = setup.device_descriptor;
                setup.device_descriptor = Arc::new(move |adapter| {
                    let mut descriptor = default_device_descriptor(adapter);
                    descriptor.memory_hints = wgpu::MemoryHints::MemoryUsage;
                    // wgpu sizes its shader-visible DX12 resource heap from this limit.
                    descriptor.required_limits.max_non_sampler_bindings = descriptor
                        .required_limits
                        .max_non_sampler_bindings
                        .min(DX12_MAX_NON_SAMPLER_BINDINGS);
                    descriptor
                });
                options.wgpu_options = WgpuConfiguration {
                    wgpu_setup: setup.into(),
                    ..Default::default()
                };
                eframe::run_native(app_name, options, create_app)
            }
            Self::Dx11 | Self::Dx9 => {
                let angle = match self {
                    Self::Dx11 => AngleBackend::D3d11,
                    _ => AngleBackend::D3d9,
                };
                with_angle_backend(angle, || eframe::run_native(app_name, options, create_app))
            }
        }
    }
}

pub fn is_startup_graphics_error(error: &eframe::Error) -> bool {
    matches!(
        error,
        eframe::Error::Glutin(_)
            | eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::OpenGL(_)
            | eframe::Error::Wgpu(_)
    )
}
