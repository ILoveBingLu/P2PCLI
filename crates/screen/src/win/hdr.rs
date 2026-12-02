//! Windows HDR anti-washout GPU 色调映射：
//! 当 Windows 显示器启用 HDR（DXGI 色彩空间为 G2084/PQ 或 G10/scRGB）时，WGC 捕获到的是
//! `DXGI_FORMAT_R16G16B16A16_FLOAT`（scRGB 线性光，1.0 = 80 nit），直接送给仅认 sRGB/BT.709 的
//! 视频处理器会导致过曝发白、文字发灰、色彩偏淡。
//! 本模块在 GPU 像素着色器中按系统当前的 SDR 白电平滑块与峰值亮度完成实时色调映射，输出标准
//! `DXGI_FORMAT_B8G8R8A8_UNORM`（sRGB），公式与 `p2pcli_core::screen::tonemap_scrgb_to_srgb` 严格一致。

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use p2pcli_core::screen::{DEFAULT_HDR_MAX_LUMINANCE_NITS, DEFAULT_HDR_SDR_WHITE_NITS, HDR_TONEMAP_KNEE};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob, ID3DInclude};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::{Interface, PCSTR, s};

pub const HDR_CHECK_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrInfo {
    pub enabled: bool,
    pub sdr_white_nits: f32,
    pub max_luminance_nits: f32,
}

impl Default for HdrInfo {
    fn default() -> Self {
        Self {
            enabled: false,
            sdr_white_nits: DEFAULT_HDR_SDR_WHITE_NITS,
            max_luminance_nits: DEFAULT_HDR_MAX_LUMINANCE_NITS,
        }
    }
}

fn utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// 查询指定显示器的当前 HDR 状态、峰值亮度与系统「SDR 内容亮度」滑块对应的白电平（nit）
pub fn detect_monitor_hdr(device: &ID3D11Device, monitor: HMONITOR) -> HdrInfo {
    let mut info = HdrInfo::default();
    let Ok(dxgi_device) = device.cast::<IDXGIDevice>() else {
        return info;
    };
    let Ok(adapter) = (unsafe { dxgi_device.GetAdapter() }) else {
        return info;
    };
    let Ok(factory) = (unsafe { adapter.GetParent::<IDXGIFactory1>() }) else {
        return info;
    };
    let mut ai = 0u32;
    while let Ok(ad) = unsafe { factory.EnumAdapters(ai) } {
        ai += 1;
        let mut oi = 0u32;
        while let Ok(output) = unsafe { ad.EnumOutputs(oi) } {
            oi += 1;
            let Ok(output6) = output.cast::<IDXGIOutput6>() else {
                continue;
            };
            let Ok(desc) = (unsafe { output6.GetDesc1() }) else {
                continue;
            };
            if desc.Monitor != monitor {
                continue;
            }
            let enabled = desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                || desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;
            info.enabled = enabled;
            if desc.MaxLuminance.is_finite() && desc.MaxLuminance > 0.0 {
                info.max_luminance_nits = desc.MaxLuminance;
            }
            if enabled {
                let gdi_name = utf16_z(&desc.DeviceName);
                if let Some(nits) = query_sdr_white_nits(&gdi_name) {
                    info.sdr_white_nits = nits;
                }
            }
            return info;
        }
    }
    info
}

fn query_sdr_white_nits(gdi_name: &str) -> Option<f32> {
    let mut path_count = 0u32;
    let mut mode_count = 0u32;
    let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
    let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::new();
    loop {
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count) } != ERROR_SUCCESS {
            return None;
        }
        paths.resize_with(path_count as usize, DISPLAYCONFIG_PATH_INFO::default);
        modes.resize_with(mode_count as usize, || unsafe { std::mem::zeroed() });
        let err = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if err == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if err != ERROR_SUCCESS {
            return None;
        }
        paths.truncate(path_count as usize);
        break;
    }

    for path in &paths {
        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut src_name.header) } != ERROR_SUCCESS.0 as i32 {
            continue;
        }
        if utf16_z(&src_name.viewGdiDeviceName) != gdi_name {
            continue;
        }
        let mut white: DISPLAYCONFIG_SDR_WHITE_LEVEL = unsafe { std::mem::zeroed() };
        white.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size: std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut white.header) } != ERROR_SUCCESS.0 as i32 {
            continue;
        }
        if white.SDRWhiteLevel > 0 {
            let nits = (white.SDRWhiteLevel as f32 / 1000.0) * 80.0;
            return Some(nits.clamp(80.0, 1000.0));
        }
    }
    None
}

const SHADER: &str = r#"
Texture2D<float4> src : register(t0);

cbuffer ToneParams : register(b0) {
    float sdr_scale;
    float peak_ratio;
    float knee;
    float _pad;
};

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float encode_srgb(float c) {
    c = clamp(c, 0.0, 1.0);
    return (c <= 0.0031308) ? (c * 12.92) : (1.055 * pow(max(c, 0.0031308), 1.0 / 2.4) - 0.055);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    float3 raw = src.Load(int3((int)pos.x, (int)pos.y, 0)).rgb;
    float3 lin = float3(
        (isfinite(raw.r) && raw.r > 0.0) ? raw.r : 0.0,
        (isfinite(raw.g) && raw.g > 0.0) ? raw.g : 0.0,
        (isfinite(raw.b) && raw.b > 0.0) ? raw.b : 0.0
    ) / sdr_scale;
    float l = dot(lin, float3(0.2126, 0.7152, 0.0722));
    if (l > knee) {
        float h = 1.0 - knee;
        float w = max(peak_ratio - knee, 0.5);
        float x = l - knee;
        float f = (x * (1.0 + x * (h / (w * w)))) / (h + x);
        float l_out = min(knee + h * f, 1.0);
        lin *= (l_out / l);
    }
    float3 srgb = float3(encode_srgb(lin.r), encode_srgb(lin.g), encode_srgb(lin.b));
    return float4(round(saturate(srgb) * 255.0) / 255.0, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct ToneParams {
    sdr_scale: f32,
    peak_ratio: f32,
    knee: f32,
    _pad: f32,
}

/// GPU 着色器转换器：R16G16B16A16_FLOAT (scRGB) -> B8G8R8A8_UNORM (sRGB)
pub struct HdrToneMapper {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    params: ID3D11Buffer,
    cached_src: Option<(usize, ID3D11ShaderResourceView)>,
    cached_dst: Option<(usize, ID3D11RenderTargetView)>,
}

impl HdrToneMapper {
    pub fn new(device: &ID3D11Device) -> Result<Self> {
        let vs_code = compile("hdr_vs", s!("vs"), s!("vs_4_0"))?;
        let ps_code = compile("hdr_ps", s!("ps"), s!("ps_4_0"))?;
        let mut vs = None;
        let mut ps = None;
        unsafe {
            device.CreateVertexShader(blob_bytes(&vs_code), None::<&ID3D11ClassLinkage>, Some(&mut vs)).context("建不了 HDR 顶点着色器")?;
            device.CreatePixelShader(blob_bytes(&ps_code), None::<&ID3D11ClassLinkage>, Some(&mut ps)).context("建不了 HDR 像素着色器")?;
        }
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ToneParams>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut buf = None;
        unsafe { device.CreateBuffer(&desc, None, Some(&mut buf)).context("建不了 HDR 常量缓冲")? };
        Ok(Self {
            vs: vs.ok_or_else(|| anyhow!("建不了 HDR 顶点着色器"))?,
            ps: ps.ok_or_else(|| anyhow!("建不了 HDR 像素着色器"))?,
            params: buf.ok_or_else(|| anyhow!("建不了 HDR 常量缓冲"))?,
            cached_src: None,
            cached_dst: None,
        })
    }

    pub fn convert(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src: &ID3D11Texture2D,
        dst: &ID3D11Texture2D,
        size: (u32, u32),
        hdr: HdrInfo,
    ) -> Result<()> {
        let dst_key = dst.as_raw() as usize;
        let rtv = match &self.cached_dst {
            Some((k, v)) if *k == dst_key => v.clone(),
            _ => {
                let mut v = None;
                unsafe { device.CreateRenderTargetView(dst, None, Some(&mut v)).context("建不了 HDR 输出视图")? };
                let v = v.ok_or_else(|| anyhow!("建不了 HDR 输出视图"))?;
                self.cached_dst = Some((dst_key, v.clone()));
                v
            }
        };
        let src_key = src.as_raw() as usize;
        let srv = match &self.cached_src {
            Some((k, v)) if *k == src_key => v.clone(),
            _ => {
                let mut v = None;
                unsafe { device.CreateShaderResourceView(src, None, Some(&mut v)).context("建不了 HDR 输入视图")? };
                let v = v.ok_or_else(|| anyhow!("建不了 HDR 输入视图"))?;
                self.cached_src = Some((src_key, v.clone()));
                v
            }
        };

        let sdr_nits = if hdr.sdr_white_nits.is_finite() { hdr.sdr_white_nits.clamp(80.0, 1000.0) } else { DEFAULT_HDR_SDR_WHITE_NITS };
        let max_nits = if hdr.max_luminance_nits.is_finite() { hdr.max_luminance_nits } else { DEFAULT_HDR_MAX_LUMINANCE_NITS };
        let tone = ToneParams {
            sdr_scale: sdr_nits / 80.0,
            peak_ratio: (max_nits.max(sdr_nits * 1.5) / sdr_nits).clamp(1.5, 16.0),
            knee: HDR_TONEMAP_KNEE,
            _pad: 0.0,
        };
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: size.0 as f32,
            Height: size.1 as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.params, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).context("映射 HDR 参数缓冲失败")?;
            std::ptr::copy_nonoverlapping(&tone, mapped.pData as *mut ToneParams, 1);
            ctx.Unmap(&self.params, 0);

            ctx.ClearState();
            ctx.IASetInputLayout(None::<&ID3D11InputLayout>);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
            ctx.RSSetViewports(Some(&[viewport]));
            ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None::<&ID3D11DepthStencilView>);
            ctx.Draw(3, 0);
            ctx.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.PSSetConstantBuffers(0, Some(&[None]));
        }
        Ok(())
    }
}

fn compile(name: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    let flags = D3DCOMPILE_OPTIMIZATION_LEVEL3 | D3DCOMPILE_ENABLE_STRICTNESS;
    let result = unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            PCSTR::null(),
            None,
            None::<&ID3DInclude>,
            entry,
            target,
            flags,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let detail = errors.map(|b| String::from_utf8_lossy(blob_bytes(&b)).into_owned()).unwrap_or_default();
        return Err(anyhow!("编译着色器 {name} 失败：{e} {detail}"));
    }
    code.ok_or_else(|| anyhow!("编译着色器 {name} 没有结果"))
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}
