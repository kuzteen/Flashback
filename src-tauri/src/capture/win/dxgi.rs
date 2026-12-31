// Desktop Duplication (DXGI): captura un monitor sin el borde amarillo de WGC. El device
// D3D11 tiene que vivir en el mismo adaptador que el output; DuplicateOutput falla si no.
use windows::core::{Interface, Result, HRESULT};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITORINFOEXW,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow, IsWindowVisible};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

use super::null_out;

pub(super) struct OutputTarget {
    pub adapter: IDXGIAdapter,
    pub output: IDXGIOutput,
}

pub(super) fn find_output(monitor: HMONITOR) -> Result<OutputTarget> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut adapter_index = 0u32;
        loop {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(a) => a,
                Err(_) => break,
            };
            adapter_index += 1;
            let mut output_index = 0u32;
            loop {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(o) => o,
                    Err(_) => break,
                };
                output_index += 1;
                let desc = output.GetDesc()?;
                if desc.Monitor == monitor {
                    return Ok(OutputTarget { adapter: adapter.cast()?, output });
                }
            }
        }
    }
    Err(windows::core::Error::new(
        HRESULT(0x80070002u32 as i32),
        "No DXGI output for the selected monitor",
    ))
}

// Device en el adaptador del monitor: DuplicateOutput lo exige. El resto del pipeline
// (encoder, Video Processor) se monta sobre este mismo device, igual que con WGC.
pub(super) fn create_device_on_adapter(adapter: &IDXGIAdapter) -> Result<ID3D11Device> {
    let mut device: Option<ID3D11Device> = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    let device = device.ok_or_else(null_out)?;
    if let Ok(dxgi) = device.cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>() {
        let _ = unsafe { dxgi.SetGPUThreadPriority(7) };
    }
    Ok(device)
}

pub(super) fn monitor_rect(monitor: HMONITOR) -> Result<RECT> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO) };
    if !ok.as_bool() {
        return Err(windows::core::Error::new(
            HRESULT(0x80070057u32 as i32),
            "GetMonitorInfo failed",
        ));
    }
    Ok(info.monitorInfo.rcMonitor)
}

pub(super) fn monitor_capture_size(monitor: HMONITOR) -> Result<(u32, u32)> {
    let rc = monitor_rect(monitor)?;
    let width = (rc.right - rc.left).max(0) as u32;
    let height = (rc.bottom - rc.top).max(0) as u32;
    Ok((width.max(2) & !1, height.max(2) & !1))
}

pub(super) fn monitor_for_window(hwnd: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
}

pub(super) fn window_is_capturable(hwnd: HWND) -> bool {
    unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
    }
}

// Client rect en coordenadas de pantalla. None si la ventana no existe, está minimizada
// o el rectángulo queda vacío.
pub(super) fn window_client_screen(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    if !window_is_capturable(hwnd) {
        return None;
    }
    let mut rc = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
        return None;
    }
    let mut tl = POINT { x: rc.left, y: rc.top };
    let mut br = POINT { x: rc.right, y: rc.bottom };
    unsafe {
        if !ClientToScreen(hwnd, &mut tl).as_bool() || !ClientToScreen(hwnd, &mut br).as_bool() {
            return None;
        }
    }
    if br.x - tl.x < 2 || br.y - tl.y < 2 {
        return None;
    }
    Some((tl.x, tl.y, br.x, br.y))
}

pub(super) fn window_capture_size(hwnd: HWND) -> Result<(u32, u32)> {
    let client = window_client_screen(hwnd).ok_or_else(|| {
        windows::core::Error::new(HRESULT(0x80004005u32 as i32), "La ventana no se puede recortar")
    })?;
    let width = ((client.2 - client.0).max(0) as u32).max(2) & !1;
    let height = ((client.3 - client.1).max(0) as u32).max(2) & !1;
    Ok((width, height))
}

pub(super) struct Duplicator {
    device: ID3D11Device,
    output: IDXGIOutput,
    duplication: IDXGIOutputDuplication,
    qpc_freq: i64,
}

pub(super) struct AcquiredFrame {
    pub tex: ID3D11Texture2D,
    pub time_hns: i64,
    pub width: u32,
    pub height: u32,
}

impl Duplicator {
    pub(super) fn open(device: &ID3D11Device, output: IDXGIOutput) -> Result<Self> {
        let duplication = duplicate_output(device, &output)?;
        Ok(Self {
            device: device.clone(),
            output,
            duplication,
            qpc_freq: qpc_frequency(),
        })
    }

    pub(super) fn recreate(&mut self) -> Result<()> {
        self.duplication = duplicate_output(&self.device, &self.output)?;
        Ok(())
    }

    // timeout_ms: 0 = no bloquear. None = no hubo frame nuevo (escritorio quieto).
    pub(super) fn acquire(&mut self, timeout_ms: u32) -> Result<Option<AcquiredFrame>> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe { self.duplication.AcquireNextFrame(timeout_ms, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => return Err(e),
            Err(e) => return Err(e),
        }
        let resource = match resource {
            Some(r) => r,
            None => {
                let _ = unsafe { self.duplication.ReleaseFrame() };
                return Ok(None);
            }
        };
        let tex: ID3D11Texture2D = match resource.cast() {
            Ok(t) => t,
            Err(e) => {
                let _ = unsafe { self.duplication.ReleaseFrame() };
                return Err(e);
            }
        };
        let mut desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        let time_hns = frame_time_hns(&info, self.qpc_freq);
        Ok(Some(AcquiredFrame {
            tex,
            time_hns,
            width: desc.Width,
            height: desc.Height,
        }))
    }

    pub(super) fn release(&self) {
        let _ = unsafe { self.duplication.ReleaseFrame() };
    }
}

fn duplicate_output(device: &ID3D11Device, output: &IDXGIOutput) -> Result<IDXGIOutputDuplication> {
    // DuplicateOutput1 (Win10 1607+) pide BGRA8 aunque el escritorio esté en HDR, así el
    // resto del pipeline (Video Processor / CopyResource) sigue viendo el mismo formato que WGC.
    if let Ok(output5) = output.cast::<IDXGIOutput5>() {
        let formats = [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM];
        match unsafe { output5.DuplicateOutput1(device, 0, &formats) } {
            Ok(dup) => return Ok(dup),
            Err(e) => {
                log::warn!("captura DXGI: DuplicateOutput1 falló ({e:?}), se prueba DuplicateOutput");
            }
        }
    }
    let output1: IDXGIOutput1 = output.cast()?;
    unsafe { output1.DuplicateOutput(device) }
}

fn qpc_frequency() -> i64 {
    let mut freq = 0i64;
    let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
    freq.max(1)
}

fn qpc_now() -> i64 {
    let mut now = 0i64;
    let _ = unsafe { QueryPerformanceCounter(&mut now) };
    now
}

fn qpc_to_hns(qpc: i64, freq: i64) -> i64 {
    ((qpc as i128) * 10_000_000 / (freq as i128)) as i64
}

// LastPresentTime viene en QPC. Si es 0 el update es solo del cursor: se usa el reloj
// actual para no romper la rejilla CFR del pump (misma escala de 100 ns que WGC).
fn frame_time_hns(info: &DXGI_OUTDUPL_FRAME_INFO, freq: i64) -> i64 {
    let qpc = if info.LastPresentTime != 0 {
        info.LastPresentTime
    } else if info.LastMouseUpdateTime != 0 {
        info.LastMouseUpdateTime
    } else {
        qpc_now()
    };
    qpc_to_hns(qpc, freq)
}

pub(super) fn is_access_lost(error: &windows::core::Error) -> bool {
    error.code() == DXGI_ERROR_ACCESS_LOST
}
