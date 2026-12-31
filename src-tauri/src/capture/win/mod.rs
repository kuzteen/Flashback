use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{IInspectable, Interface, Result, BOOL, GUID, HSTRING, PCWSTR};
use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{E_POINTER, HANDLE, HMODULE, HWND, LPARAM, LUID, RECT, SYSTEMTIME};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetDIBits, GetMonitorInfoW, ReleaseDC, SelectObject, SetStretchBltMode, StretchBlt,
    BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HALFTONE, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority,
    AVRT_PRIORITY_HIGH,
};

// Valor Win32 de MONITORINFOF_PRIMARY (no lo genera el crate windows).
const MONITORINFOF_PRIMARY: u32 = 1;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    GW_OWNER,
};

use super::{AudioInput, CaptureStatus, MonitorInfo};
use crate::audio;

mod encoder;
mod scaler;
use encoder::{build_converter, build_encoder};
use scaler::VideoBlt;

pub fn encoder_options() -> std::result::Result<super::EncoderOptions, String> {
    std::thread::spawn(|| {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|error| error.to_string())?;
        let result = (|| {
            let adapter_luid = default_capture_adapter_luid().map_err(|error| {
                let code = error.code().0 as u32;
                format!("capture adapter lookup failed HRESULT=0x{code:08X}: {error}")
            })?;
            let (available, auto) = encoder::encoder_options(adapter_luid)
                .map_err(|error| {
                    let code = error.code().0 as u32;
                    format!("adapter-scoped encoder enumeration failed HRESULT=0x{code:08X}: {error}")
                })?;
            Ok(super::EncoderOptions { available, auto })
        })();
        unsafe { CoUninitialize() };
        result
    })
    .join()
    .map_err(|_| "encoder options worker panicked".to_string())?
}

// create_device() uses D3D11CreateDevice with a null adapter, which selects the first DXGI
// adapter. Settings uses the same DXGI enumeration without creating an extra D3D11 device.
fn default_capture_adapter_luid() -> Result<LUID> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(0)?;
        Ok(adapter.GetDesc()?.AdapterLuid)
    }
}
mod monitors;
use monitors::{
    enum_monitors, monitor_info, resolve_game_window, resolve_monitor, resolve_target_item,
    screen_number,
};
mod livemux;
use livemux::{mux_replay, LiveMux};
mod dxgi;
mod method;
use method::{parse_pref, resolve as resolve_backend, wgc_borderless_supported, Backend};

// Helper genérico de Media Foundation (lee un blob de un IMFMediaType); lo usan tanto el
// pipeline como el muxer, por eso vive aquí y es visible para los submódulos.
pub(super) fn blob(mt: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
    unsafe {
        let size = mt.GetBlobSize(key).ok()?;
        if size == 0 {
            return None;
        }
        let mut v = vec![0u8; size as usize];
        mt.GetBlob(key, &mut v, None).ok()?;
        Some(v)
    }
}

#[derive(Default)]
pub(super) struct Stats {
    frames: AtomicU64,
    width: AtomicU32,
    height: AtomicU32,
}

struct Running {
    stop: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<JoinHandle<()>>,
    stats: Arc<Stats>,
    started: Instant,
    result: Arc<Mutex<Option<String>>>,
    source: String,
}

// Grabación manual en curso. Con el replay activo sobre el mismo objetivo se engancha a él
// (Tapped): mismo encoder, sin segunda captura ni segunda codificación, y sigue los rebuilds del
// replay (otra ventana del juego, device perdido). Sin replay usa su propio pipeline (Own).
enum Manual {
    Own(Running),
    Tapped { buffer: Arc<Mutex<ReplayBuffer>>, started: Instant, source: String },
}

static STATE: Mutex<Option<Manual>> = Mutex::new(None);

// Recuperación de envenenamiento (§4.4): si un hilo del pipeline hace panic mientras
// sostiene un lock, el Mutex queda envenenado. Sin esto, TODO lock().unwrap() posterior
// haría panic en cascada y dejaría la captura muerta hasta reiniciar la app. Recuperamos
// el guard igualmente: nuestras estructuras se reconstruyen por sesión, así que seguir es
// preferible a brickear. Úsese lock_ok() en vez de lock().unwrap() en todo el módulo.
trait LockRecover<T> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T>;
}
impl<T> LockRecover<T> for Mutex<T> {
    fn lock_ok(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// Ejecuta el cuerpo de un hilo del pipeline conteniendo cualquier panic: lo registra en vez
// de dejar que se propague. Combinado con lock_ok(), un fallo transitorio del encoder/COM no
// tumba el proceso ni contamina la siguiente sesión de captura.
fn contain_panic(label: &str, body: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_err() {
        log::error!("{label}: hilo terminado por panic (contenido)");
    }
}

// Media Foundation se inicializa una sola vez por proceso; no se apaga porque
// vive lo que dure la app.
static MF_INIT: Once = Once::new();
fn ensure_mf() {
    MF_INIT.call_once(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    });
}

pub fn list_monitors() -> Vec<MonitorInfo> {
    // Un único DC del escritorio virtual sirve para fotografiar todas las
    // pantallas (cada una vive en su trozo de coordenadas del rcMonitor).
    let screen_dc = unsafe { GetDC(None) };
    let mut monitors: Vec<MonitorInfo> = enum_monitors()
        .into_iter()
        .enumerate()
        .filter_map(|(i, hmon)| monitor_info(hmon, i, screen_dc))
        .collect();
    if !screen_dc.is_invalid() {
        unsafe { ReleaseDC(None, screen_dc) };
    }
    // De izquierda a derecha, como están puestos en el escritorio: el selector es una fila de
    // monitores y se lee como el mapa de Configuración de Windows. Ni el orden de
    // EnumDisplayMonitors ni cuál sea el principal tienen que ver con dónde está cada uno.
    monitors.sort_by_key(|m| (m.origin.0, m.origin.1, screen_number(&m.id).unwrap_or(u32::MAX)));
    monitors
}

// Entradas de audio (micrófonos) del sistema, con su nombre amigable. Vía
// WinRT DeviceInformation: da el nombre sin pedir permiso de micrófono. Se
// hace en un hilo MTA propio para no depender del apartamento del llamante.
pub fn list_audio_inputs() -> Vec<AudioInput> {
    std::thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let out = audio_inputs().unwrap_or_default();
        unsafe { CoUninitialize() };
        out
    })
    .join()
    .unwrap_or_default()
}

fn audio_inputs() -> Result<Vec<AudioInput>> {
    let collection = DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::AudioCapture)?.get()?;
    let mut out = Vec::new();
    for device in &collection {
        out.push(AudioInput {
            id: device.Id()?.to_string(),
            name: device.Name()?.to_string(),
        });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub fn start(
    target: String,
    out_dir: String,
    fps: u32,
    quality: String,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: String,
    capture_method: String,
) -> std::result::Result<bool, String> {
    let mut guard = STATE.lock_ok();
    if let Some(m) = guard.as_ref() {
        return Ok(matches!(m, Manual::Tapped { .. }));
    }
    // Se fija al empezar: si el juego se cierra antes de parar, el clip sigue siendo suyo.
    let source = super::source_label(Some(&target));

    let replay = REPLAY_STATE
        .lock_ok()
        .as_ref()
        .filter(|r| r.target == target)
        .map(|r| r.buffer.clone());
    if let Some(buffer) = replay {
        // Sin ningún keyframe todavía en el buffer (replay recién armado o juego minimizado desde
        // el arranque) no hay desde dónde empezar: se cae al pipeline propio.
        let attached = buffer.lock_ok().attach_recording(&out_dir);
        if attached.is_some() {
            log::info!("grabación manual: iniciada sobre el replay ({source})");
            *guard = Some(Manual::Tapped { buffer, started: Instant::now(), source });
            return Ok(true);
        }
    }

    let fps = clamp_fps(fps);
    log::info!(
        "grabación manual: iniciando pipeline propio ({source}; objetivo={target}, {fps} fps, calidad={quality}, {resolution}p, mic={mic}, encoder={encoder_pref}, captura={capture_method})"
    );
    let factor = bitrate_factor(&quality);
    let stats = Arc::new(Stats::default());
    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let result = Arc::new(Mutex::new(None));
    let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<(), String>>();

    let stats_t = stats.clone();
    let stop_t = stop.clone();
    let result_t = result.clone();
    let handle = std::thread::Builder::new()
        .name("flashback-capture".into())
        .spawn(move || {
            contain_panic("capture", || {
                capture_thread(
                    target, out_dir, fps, factor, resolution, mic, mic_device,
                    encoder_pref, capture_method, stop_t, stats_t, result_t, ready_tx,
                )
            })
        })
        .map_err(|e| e.to_string())?;

    // El hilo construye el pipeline WGC + encoder y reporta éxito o error antes
    // de ponerse a recibir frames; así start() puede devolver un fallo real.
    match ready_rx.recv() {
        Ok(Ok(())) => {
            *guard = Some(Manual::Own(Running {
                stop,
                handle: Some(handle),
                stats,
                started: Instant::now(),
                result,
                source,
            }));
            Ok(false)
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            log::error!("grabación manual: no se pudo iniciar: {e}");
            Err(e)
        }
        Err(_) => {
            log::error!("grabación manual: el hilo de captura terminó antes de arrancar");
            Err("El hilo de captura terminó inesperadamente".into())
        }
    }
}

// Devuelve la ruta del MP4 guardado (None si algo falló al finalizar el muxer).
pub fn stop() -> Option<String> {
    let manual = STATE.lock_ok().take();
    match manual {
        Some(Manual::Own(mut running)) => {
            let (lock, cv) = &*running.stop;
            *lock.lock_ok() = true;
            cv.notify_all();
            if let Some(h) = running.handle.take() {
                let _ = h.join();
            }
            let path = running.result.lock_ok().take();
            log_manual_stop(path.as_deref(), running.started, 1);
            super::tag_source(path.as_deref(), &running.source);
            path
        }
        // Se suelta del buffer bajo su lock y se cierra fuera de él: el Finalize del MP4 no debe
        // frenar al encoder, que sigue alimentando el replay.
        Some(Manual::Tapped { buffer, source, started }) => {
            let Some(rec) = buffer.lock_ok().recording.take() else {
                log::warn!("grabación manual: el replay ya no tenía la grabación enganchada");
                return None;
            };
            let mut paths = rec.parts.clone();
            let path = rec.finish();
            if let Some(p) = path.as_ref().filter(|p| !paths.contains(p)) {
                paths.push(p.clone());
            }
            log_manual_stop(path.as_deref(), started, paths.len());
            super::tag_source(paths.iter().map(String::as_str), &source);
            path
        }
        None => None,
    }
}

fn log_manual_stop(path: Option<&str>, started: Instant, parts: usize) {
    let secs = started.elapsed().as_secs();
    match path {
        Some(p) => log::info!(
            "grabación manual: parada tras {secs} s, {parts} archivo(s), {:.1} MB",
            std::fs::metadata(p).map(|m| m.len() as f64 / 1e6).unwrap_or(0.0)
        ),
        None => log::error!("grabación manual: parada tras {secs} s sin archivo final"),
    }
}

pub fn status() -> CaptureStatus {
    let guard = STATE.lock_ok();
    match guard.as_ref() {
        Some(Manual::Own(r)) => CaptureStatus {
            running: true,
            frames: r.stats.frames.load(Ordering::Relaxed),
            width: r.stats.width.load(Ordering::Relaxed),
            height: r.stats.height.load(Ordering::Relaxed),
            seconds: r.started.elapsed().as_secs_f64(),
            tapped: false,
        },
        Some(Manual::Tapped { buffer, started, .. }) => {
            let b = buffer.lock_ok();
            CaptureStatus {
                running: true,
                frames: 0,
                width: b.width,
                height: b.height,
                seconds: started.elapsed().as_secs_f64(),
                tapped: true,
            }
        }
        None => CaptureStatus::default(),
    }
}

// El hilo de captura es dueño de los objetos COM/WGC: los crea con su propio
// apartamento MTA y los suelta en el mismo hilo antes de salir.
#[allow(clippy::too_many_arguments)]
fn capture_thread(
    target: String,
    out_dir: String,
    fps: u32,
    factor: f64,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: String,
    capture_method: String,
    stop: Arc<(Mutex<bool>, Condvar)>,
    stats: Arc<Stats>,
    result: Arc<Mutex<Option<String>>>,
    ready: mpsc::Sender<std::result::Result<(), String>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _timer = TimerRes::new();
    let _mmcss = MmcssTask::new("Capture");

    // Mismo pipeline que el Instant Replay (encoder de vídeo con VBR limpio + AAC), pero
    // volcando los paquetes a un muxer en directo (LiveMux) en vez de al ring buffer.
    let (pipe, mux, video_sink) = match build_manual(
        &stats, &target, &out_dir, fps, factor, resolution, mic, mic_device,
        &encoder_pref, &capture_method,
    )
    .map_err(|e| format!("{e:?}"))
    {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            unsafe { CoUninitialize() };
            return;
        }
    };

    // El pump espera un Arc<AtomicBool>; un hilo puente traduce el stop público
    // (Mutex/Condvar) a ese atómico para reaccionar al instante.
    let pump_stop = Arc::new(AtomicBool::new(false));
    let bridge_stop = pump_stop.clone();
    let bridge_signal = stop.clone();
    let bridge = std::thread::spawn(move || {
        let (lock, cv) = &*bridge_signal;
        let mut stopped = lock.lock_ok();
        while !*stopped {
            let (s, _) = cv
                .wait_timeout(stopped, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner());
            stopped = s;
        }
        bridge_stop.store(true, Ordering::SeqCst);
    });

    // La grabación manual usa el camino "monitor" del pump (window_mode=false): sin cartel de
    // fuera de foco ni pausa por minimizado (funciones del Instant Replay en segundo plano).
    run_pump(&pipe, &pump_stop, &video_sink, false);

    // Orden de parada: cortar primero las fuentes (WGC + audio) para que el flush final de
    // audio vea las colas completas, y luego cerrar el MP4.
    teardown_replay(pipe);
    *result.lock_ok() = finish_mux(&mux);

    // Si el pump salió por su cuenta (no por stop del usuario), destraba el hilo puente.
    {
        let (lock, cv) = &*stop;
        *lock.lock_ok() = true;
        cv.notify_all();
    }
    let _ = bridge.join();
    unsafe { CoUninitialize() };
}

// ===================== PIPELINE DE CODIFICACIÓN (replay + manual) =====================
//
// Poseemos el MFT del encoder H.264 por hardware para tee-ar sus paquetes ya codificados a un
// VideoPacketSink. Como los encoders HW comen NV12, intercalamos el Video Processor MFT
// (BGRA→NV12 en GPU). El Instant Replay envía los paquetes a un ring buffer en RAM (guardado
// bajo demanda) y la grabación manual a un muxer en directo (LiveMux); ambos comparten
// build_pipeline_core y el bombeo. Se muxea siempre en passthrough (sin recodificar).

const CLSID_VIDEO_PROCESSOR_MFT: GUID = GUID::from_u128(0x88753b26_5b24_49bd_b2e7_0c445c78c982);

// Valores de MF_EVENT_TYPE para los MFT asíncronos (no dependemos de cómo los
// represente el crate).
const ME_TRANSFORM_NEED_INPUT: u32 = 601;
const ME_TRANSFORM_HAVE_OUTPUT: u32 = 602;

// Datos de un paquete ya codificado, compartidos por referencia: guardar el replay o engancharle
// una grabación toma los paquetes sin copiar sus bytes (con un buffer de minutos serían GB).
type Bytes = Arc<Vec<u8>>;

struct Packet {
    data: Bytes,
    time: i64,
    dur: i64,
    key: bool,
}

// Cada paquete AAC es independiente (no hay GOP/keyframes), así que se poda por
// tiempo sin anclar a nada: simplemente se descartan los más viejos que la ventana.
struct AudioTrackBuf {
    spec: audio::TrackSpec,
    packets: VecDeque<Packet>,
    user_data: Vec<u8>,
    payload_type: u32,
    window_ns: i64,
}

impl AudioTrackBuf {
    fn new(spec: audio::TrackSpec, window_ns: i64) -> AudioTrackBuf {
        AudioTrackBuf { spec, packets: VecDeque::new(), user_data: Vec::new(), payload_type: 0, window_ns }
    }

    fn push(&mut self, data: Bytes, time: i64, dur: i64) {
        self.packets.push_back(Packet { data, time, dur, key: false });
        let Some(latest) = self.packets.back().map(|p| p.time) else {
            return;
        };
        let cutoff = latest - self.window_ns;
        while let Some(front) = self.packets.front() {
            if front.time <= cutoff {
                self.packets.pop_front();
            } else {
                break;
            }
        }
    }
}

// Copia inmutable de una pista de audio del ring buffer, lista para muxear sin
// mantener el lock de ReplayBuffer mientras se escribe a disco.
struct AudioMuxTrack {
    spec: audio::TrackSpec,
    packets: Vec<(Bytes, i64, i64)>,
    user_data: Vec<u8>,
    payload_type: u32,
}

impl From<&AudioTrackBuf> for AudioMuxTrack {
    fn from(t: &AudioTrackBuf) -> AudioMuxTrack {
        AudioMuxTrack {
            spec: t.spec.clone(),
            packets: t.packets.iter().map(|p| (p.data.clone(), p.time, p.dur)).collect(),
            user_data: t.user_data.clone(),
            payload_type: t.payload_type,
        }
    }
}

struct ReplayBuffer {
    packets: VecDeque<Packet>,
    seq_header: Vec<u8>,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    window_ns: i64,
    audio: Vec<AudioTrackBuf>,
    // Grabación manual enganchada al replay: recibe los mismos paquetes que el ring, bajo el
    // mismo lock, así no hay paquetes perdidos ni repetidos al engancharla o soltarla.
    recording: Option<Recording>,
}

impl ReplayBuffer {
    fn new(seconds: u32, width: u32, height: u32, fps: u32, bitrate: u32) -> ReplayBuffer {
        ReplayBuffer {
            packets: VecDeque::new(),
            seq_header: Vec::new(),
            width,
            height,
            fps,
            bitrate,
            window_ns: seconds.max(1) as i64 * 10_000_000,
            audio: Vec::new(),
            recording: None,
        }
    }

    fn init_audio(&mut self, specs: &[audio::TrackSpec]) {
        // El guardado ancla el clip al IDR anterior al inicio de la ventana (hasta ~1 GOP
        // atrás), así que el audio debe conservar historia hasta ahí; con la misma ventana que
        // el vídeo, su paquete más antiguo cae en el inicio de la ventana y el clip arranca con
        // vídeo pero sin audio. Se le da al audio la ventana de vídeo + un GOP + margen; el
        // exceso lo descarta el muxer (paquetes con time < base). Coste: ~1,5 s extra de AAC.
        let gop_ns = self.fps.max(8) as i64 * 10_000_000 / self.fps.max(1) as i64;
        let audio_window = self.window_ns + gop_ns + 5_000_000;
        self.audio = specs.iter().map(|s| AudioTrackBuf::new(s.clone(), audio_window)).collect();
    }

    // Prepara el ring para un nuevo segmento de captura (arranque o rebuild por retarget a
    // otra ventana / recuperación de device-lost). Cada rebuild reinicia el PTS del pipeline
    // a ~0; como la poda asume timestamps monótonos, conservar paquetes del segmento anterior
    // rompería esa invariante y el ring crecería sin límite. El replay significa "últimos N s
    // de la captura actual": se arranca de cero, igual que el audio (init_audio recrea sus
    // buffers en cada rebuild).
    fn begin_segment(&mut self, width: u32, height: u32, fps: u32, bitrate: u32) {
        self.packets.clear();
        self.seq_header.clear();
        self.width = width;
        self.height = height;
        self.fps = fps;
        self.bitrate = bitrate;
    }

    fn push_audio(&mut self, track: usize, data: Vec<u8>, time: i64, dur: i64) {
        let data = Arc::new(data);
        if let Some(rec) = &self.recording {
            rec.mux.push_audio(track, data.clone(), time, dur);
        }
        if let Some(t) = self.audio.get_mut(track) {
            t.push(data, time, dur);
        }
    }

    fn set_user_data(&mut self, track: usize, data: Vec<u8>) {
        if let Some(t) = self.audio.get_mut(track) {
            t.user_data = data;
        }
    }

    fn set_payload_type(&mut self, track: usize, v: u32) {
        let header = self.audio.get_mut(track).map(|t| {
            t.payload_type = v;
            t.user_data.clone()
        });
        if let (Some(rec), Some(ud)) = (&self.recording, header) {
            if !ud.is_empty() {
                rec.mux.set_audio_header(track, ud, v);
            }
        }
    }

    fn push(&mut self, data: Vec<u8>, time: i64, dur: i64, key: bool) {
        let data = Arc::new(data);
        if let Some(rec) = &self.recording {
            rec.mux.push_video_bytes(data.clone(), time, dur, key);
        }
        self.packets.push_back(Packet { data, time, dur, key });
        self.trim();
    }

    fn audio_specs(&self) -> Vec<audio::TrackSpec> {
        self.audio.iter().map(|t| t.spec.clone()).collect()
    }

    // Engancha una grabación manual al replay. Arranca desde el último keyframe del buffer (hasta
    // ~1 s antes de pulsar), con sus cabeceras ya conocidas, así empieza al instante y sin esperar
    // al siguiente keyframe del encoder.
    fn attach_recording(&mut self, out_dir: &str) -> Option<String> {
        let start = self.packets.iter().rposition(|p| p.key)?;
        let mux = LiveMux::new(reserve_clip_path(out_dir), self.width, self.height, self.audio_specs());
        if !self.seq_header.is_empty() {
            mux.set_seq_header(self.seq_header.clone());
        }
        let from = self.packets[start].time;
        for (i, t) in self.audio.iter().enumerate() {
            if !t.user_data.is_empty() {
                mux.set_audio_header(i, t.user_data.clone(), t.payload_type);
            }
        }
        for p in self.packets.iter().skip(start) {
            mux.push_video_bytes(p.data.clone(), p.time, p.dur, p.key);
        }
        for (i, t) in self.audio.iter().enumerate() {
            for p in t.packets.iter().filter(|p| p.time >= from) {
                mux.push_audio(i, p.data.clone(), p.time, p.dur);
            }
        }
        let path = mux.path().to_string();
        self.recording = Some(Recording { mux, out_dir: out_dir.to_string(), parts: Vec::new() });
        Some(path)
    }

    // Tras reconstruir el pipeline (llamar después de init_audio): con el mismo tamaño y audio la
    // grabación sigue en su archivo; si cambió, el MP4 no puede cambiar de formato a mitad, así
    // que se cierra esa parte y sigue en un archivo nuevo.
    fn recording_segment(&mut self) {
        let (w, h) = (self.width, self.height);
        let specs = self.audio_specs();
        let Some(rec) = self.recording.as_mut() else { return };
        if rec.mux.dims() == (w, h) && rec.mux.audio_specs() == specs.as_slice() {
            rec.mux.new_segment();
            return;
        }
        if let Some(path) = finish_mux(&rec.mux) {
            rec.parts.push(path);
        }
        rec.mux = LiveMux::new(reserve_clip_path(&rec.out_dir), w, h, specs);
    }

    // Mantener acotado el buffer: descartar hasta el último keyframe anterior al
    // inicio de la ventana, para que siempre podamos empezar el MP4 en un IDR.
    fn trim(&mut self) {
        let Some(latest) = self.packets.back().map(|p| p.time) else {
            return;
        };
        let cutoff = latest - self.window_ns;
        let mut anchor = 0usize;
        for (i, p) in self.packets.iter().enumerate() {
            if p.time > cutoff {
                break;
            }
            if p.key {
                anchor = i;
            }
        }
        for _ in 0..anchor {
            self.packets.pop_front();
        }
    }
}

// Destino de los paquetes de vídeo ya codificados que emite el pump. Dos implementaciones:
// el ring buffer del Instant Replay (RAM, acotado por segundos) y el muxer en directo de la
// grabación manual (disco). El pump habla con este trait para compartir un solo pipeline de
// codificación entre ambos modos (CLAUDE.md §4).
trait VideoPacketSink: Send + Sync + 'static {
    fn set_seq_header(&self, bytes: Vec<u8>);
    fn push_video(&self, data: Vec<u8>, time: i64, dur: i64, key: bool);
}

impl VideoPacketSink for Mutex<ReplayBuffer> {
    fn set_seq_header(&self, bytes: Vec<u8>) {
        let mut b = self.lock_ok();
        if let Some(rec) = &b.recording {
            rec.mux.set_seq_header(bytes.clone());
        }
        b.seq_header = bytes;
    }
    fn push_video(&self, data: Vec<u8>, time: i64, dur: i64, key: bool) {
        self.lock_ok().push(data, time, dur, key);
    }
}

// Grabación manual que vive colgada del replay. Si un rebuild cambia el formato, las partes ya
// cerradas quedan en `parts` y se sigue en un archivo nuevo.
struct Recording {
    mux: Arc<LiveMux>,
    out_dir: String,
    parts: Vec<String>,
}

impl Recording {
    fn finish(self) -> Option<String> {
        finish_mux(&self.mux).or_else(|| self.parts.last().cloned())
    }
}

// Cierra el MP4 de una grabación; si no quedó un clip válido (nada grabado o el muxer falló)
// borra el archivo reservado o a medio escribir, que sin índice no se puede reproducir.
fn finish_mux(mux: &LiveMux) -> Option<String> {
    let saved = mux.finalize();
    if saved.is_none() {
        let _ = std::fs::remove_file(mux.path());
    }
    saved
}

struct ReplayRunning {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    buffer: Arc<Mutex<ReplayBuffer>>,
    out_dir: String,
    target: String,
}

static REPLAY_STATE: Mutex<Option<ReplayRunning>> = Mutex::new(None);

// Textura envuelta para poder cruzar el canal: solo se usa de forma serializada
// (FrameArrived produce, el hilo de bombeo consume) con el device multihilo-protegido.
struct SendTex(ID3D11Texture2D);
unsafe impl Send for SendTex {}

// Frame BGRA CRUDO que cruza del hilo de pacing (reloj) al worker del encoder. El worker
// hace el convert BGRA→NV12 + el ProcessInput, así el hilo del reloj no toca la GPU y no se
// congela cuando el juego satura la GPU. `tex` es una referencia contada a una textura del
// ring BGRA (vive mientras el worker; scope hace join antes de soltar el pipe). force_key
// marca el frame que debe abrir un GOP nuevo (cartel↔juego).
struct SendItem {
    tex: ID3D11Texture2D,
    pts: i64,
    force_key: bool,
    // Contador de escritura del slot del ring del que salió `tex` (u64::MAX = cartel, que no
    // vive en el ring y nunca es stale). El worker lo valida contra FeedCtx.seq antes de usarlo.
    seq: u64,
}
unsafe impl Send for SendItem {}

struct FeedCtx {
    ctx: ID3D11DeviceContext,
    ring: Vec<ID3D11Texture2D>,
    // Some: el anillo es NV12 de salida y el handler escribe con este blt; None: BGRA nativo.
    direct: Option<VideoBlt>,
    next: AtomicUsize,
    // Contador global de la última escritura en cada slot del ring. El worker lo compara
    // con el que viajó junto al frame: si no coincide, el handler ya sobreescribió ese slot
    // (el ring dio la vuelta mientras el frame esperaba en cola) y el frame es basura. Así
    // se descarta en vez de encodear contenido "del futuro" con un PTS viejo.
    seq: Vec<AtomicU64>,
    tx: mpsc::Sender<(SendTex, i64, u64)>,
}
unsafe impl Send for FeedCtx {}
unsafe impl Sync for FeedCtx {}

#[allow(clippy::too_many_arguments)]
pub fn start_replay(
    target: String,
    out_dir: String,
    seconds: u32,
    fps: u32,
    quality: String,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: String,
    capture_method: String,
    // Se invoca cuando la captura se re-arma contra otra ventana del juego (modo Aplicación),
    // para que la UI vuelva a mostrar el toast "Listo para clipear". Desacopla capture.rs de
    // Tauri: lib.rs pasa un cierre que emite el evento.
    on_retarget: Box<dyn Fn() + Send>,
    // Texto del cartel "fuera de foco", ya localizado por el llamador (capture.rs no conoce
    // el idioma).
    card_text: String,
) -> std::result::Result<(), String> {
    let mut guard = REPLAY_STATE.lock_ok();
    if guard.is_some() {
        return Ok(());
    }

    let fps = clamp_fps(fps);
    log::info!(
        "replay: iniciando (objetivo={target}, {seconds} s, {fps} fps, calidad={quality}, {resolution}p, mic={mic}, encoder={encoder_pref}, captura={capture_method})"
    );
    let factor = bitrate_factor(&quality);
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let buffer: Arc<Mutex<ReplayBuffer>> =
        Arc::new(Mutex::new(ReplayBuffer::new(seconds, 0, 0, fps, 0)));
    let (ready_tx, ready_rx) = mpsc::channel::<std::result::Result<(), String>>();

    let stop_t = stop.clone();
    let buf_t = buffer.clone();
    let target_kept = target.clone();
    let handle = std::thread::Builder::new()
        .name("flashback-replay".into())
        .spawn(move || {
            contain_panic("replay", || {
                replay_thread(
                    target, seconds, fps, factor, resolution, mic, mic_device,
                    encoder_pref, capture_method, stop_t, buf_t, stats, ready_tx, on_retarget, card_text,
                )
            })
        })
        .map_err(|e| e.to_string())?;

    match ready_rx.recv() {
        Ok(Ok(())) => {
            *guard = Some(ReplayRunning {
                stop,
                handle: Some(handle),
                buffer,
                out_dir,
                target: target_kept,
            });
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            log::error!("replay: no se pudo iniciar: {e}");
            Err(e)
        }
        Err(_) => {
            log::error!("replay: el hilo terminó antes de arrancar");
            Err("El hilo de replay terminó inesperadamente".into())
        }
    }
}

pub fn stop_replay() {
    let running = REPLAY_STATE.lock_ok().take();
    if let Some(mut r) = running {
        log::info!("replay: detenido");
        r.stop.store(true, Ordering::SeqCst);
        if let Some(h) = r.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn replay_active() -> bool {
    REPLAY_STATE.lock_ok().is_some()
}

// Objetivo del replay en marcha ("window" o el id de un monitor), o None si está apagado.
pub fn replay_target() -> Option<String> {
    REPLAY_STATE.lock_ok().as_ref().map(|r| r.target.clone())
}

// Clip ya fijado: referencias a los paquetes del ring en el instante del atajo. Escribirlo es lo
// lento (el MP4 entero a disco), así que quien guarda avisa al usuario antes de llamar a `write`.
pub struct PendingReplay {
    out_dir: String,
    source: String,
    packets: Vec<(Bytes, i64, i64, bool)>,
    seq_header: Vec<u8>,
    width: u32,
    height: u32,
    audio: Vec<AudioMuxTrack>,
}

pub fn save_replay(source: &str) -> Option<String> {
    begin_save_replay(source)?.write()
}

// Fija los últimos N s del ring desde el último IDR. Solo clona referencias bajo el lock, así que
// es instantáneo y no frena el hilo de codificación.
pub fn begin_save_replay(source: &str) -> Option<PendingReplay> {
    let (buffer, out_dir) = {
        let guard = REPLAY_STATE.lock_ok();
        let r = guard.as_ref()?;
        (r.buffer.clone(), r.out_dir.clone())
    };

    let (packets, total, seq_header, width, height, audio) = {
        let buf = buffer.lock_ok();
        let start = buf.packets.iter().position(|p| p.key);
        // Solo se copian referencias: el lock dura lo mismo con 30 s que con 15 min de buffer y
        // la RAM no se duplica al guardar.
        let pkts: Vec<(Bytes, i64, i64, bool)> = match start {
            Some(s) => buf
                .packets
                .iter()
                .skip(s)
                .map(|p| (p.data.clone(), p.time, p.dur, p.key))
                .collect(),
            None => Vec::new(),
        };
        (
            pkts,
            buf.packets.len(),
            buf.seq_header.clone(),
            buf.width,
            buf.height,
            buf.audio.iter().map(AudioMuxTrack::from).collect::<Vec<_>>(),
        )
    };

    // Sin keyframe en el buffer aún no se puede empezar el MP4 en un IDR.
    if packets.is_empty() {
        if total == 0 {
            log::warn!("save_replay: el ring buffer de vídeo está vacío (el encoder aún no ha producido ningún paquete)");
        } else {
            log::warn!("save_replay: {total} paquetes en el buffer pero ninguno es keyframe todavía");
        }
        return None;
    }

    // El MP4 necesita el AudioSpecificConfig (user_data) de cada pista AAC para escribir el
    // `esds`. Si una pista no llegó a producir ese config (p. ej. el encoder AAC no pudo con el formato
    // del dispositivo) se omite, y el replay se guarda sin ella en vez de fallar. Una pista sin
    // paquetes (una app que no estuvo abierta) tampoco entra.
    let audio: Vec<AudioMuxTrack> = audio
        .into_iter()
        .filter(|t| {
            if t.user_data.is_empty() {
                log::warn!("save_replay: pista {} omitida (sin config AAC válida)", t.spec.id);
            }
            !t.user_data.is_empty() && !t.packets.is_empty()
        })
        .collect();

    Some(PendingReplay {
        out_dir,
        source: source.to_string(),
        packets,
        seq_header,
        width,
        height,
        audio,
    })
}

impl PendingReplay {
    pub fn write(self) -> Option<String> {
        let path = reserve_clip_path(&self.out_dir);
        let started = Instant::now();
        let secs = match (self.packets.first(), self.packets.last()) {
            (Some(a), Some(b)) => (b.1 + b.2 - a.1) as f64 / 1e7,
            _ => 0.0,
        };
        let audio = if self.audio.is_empty() {
            "sin audio".to_string()
        } else {
            self.audio.iter().map(|t| t.spec.id.as_str()).collect::<Vec<_>>().join(" + ")
        };
        let (width, height) = (self.width, self.height);
        match mux_replay(&path, &self.packets, &self.seq_header, self.width, self.height, self.audio) {
            Ok(()) => {
                log::info!(
                    "replay guardado: {secs:.1} s, {width}x{height}, {audio}, {:.1} MB en {} ms ({})",
                    std::fs::metadata(&path).map(|m| m.len() as f64 / 1e6).unwrap_or(0.0),
                    started.elapsed().as_millis(),
                    if self.source.is_empty() { "?" } else { &self.source }
                );
                if !self.source.is_empty() {
                    let _ = crate::library::write_embedded_source(std::path::Path::new(&path), &self.source);
                }
                Some(path)
            }
            Err(e) => {
                log::error!("save_replay: fallo al escribir el MP4: {e}");
                // Un MP4 a medio escribir con el índice delante apuntaría a datos que no están:
                // se borra para no dejar un clip roto en la biblioteca.
                let _ = std::fs::remove_file(&path);
                None
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn replay_thread(
    target: String,
    seconds: u32,
    fps: u32,
    factor: f64,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: String,
    capture_method: String,
    stop: Arc<AtomicBool>,
    buffer: Arc<Mutex<ReplayBuffer>>,
    stats: Arc<Stats>,
    ready: mpsc::Sender<std::result::Result<(), String>>,
    on_retarget: Box<dyn Fn() + Send>,
    card_text: String,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _timer = TimerRes::new();
    let _mmcss = MmcssTask::new("Capture");

    let _ = seconds;

    // El instant replay vive en segundo plano. En modo ventana (juego) la ventana puede
    // estar minimizada o aún sin abrir cuando se arma: en vez de fallar, se deja armado y
    // se espera (poll) a que sea capturable, de modo que abrir/restaurar el juego después
    // empieza a bufferear solo, sin reactivar el replay a mano. Si la sesión se corta y no
    // se pidió parar, se reintenta (reconexión). En modo monitor un fallo es definitivo.
    let window_mode = target == "window";
    // El pump escribe a través de VideoPacketSink; el replay usa el ring buffer como sink.
    let video_sink: Arc<dyn VideoPacketSink> = buffer.clone();
    let mut announced = false;
    // El pump anterior salió por retarget: la próxima reconstrucción exitosa apunta a otra
    // ventana del juego, así que al lograrla se avisa a la UI (toast "Listo para clipear").
    let mut retargeting = false;
    // En modo ventana el bucle reintenta cada 400 ms mientras el juego está minimizado o cerrado:
    // solo se registra cuando el motivo cambia, o el archivo se llenaría de la misma línea.
    let mut last_err: Option<String> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let built = build_replay(
            &buffer, &stats, &target, fps, factor, resolution, mic,
            mic_device.clone(), &encoder_pref, &capture_method, window_mode, &card_text,
        )
        .map_err(|e| format!("{e:?}"));
        match built {
            Ok(pipe) => {
                last_err = None;
                if !announced {
                    let _ = ready.send(Ok(()));
                    announced = true;
                } else if retargeting {
                    on_retarget();
                }
                run_pump(&pipe, &stop, &video_sink, window_mode);
                let lost = pipe.device_lost.load(Ordering::SeqCst);
                let resized = pipe.size_changed.load(Ordering::SeqCst);
                let retargeted = pipe.retarget.load(Ordering::SeqCst);
                teardown_replay(pipe);
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                // En modo monitor el pump solo sale por stop, device perdido o cambio de tamaño, y
                // un monitor sí cambia de tamaño: un juego a pantalla completa que cambia la
                // resolución, una tele que se conecta o un cambio en Configuración. Antes eso
                // terminaba el hilo y el replay quedaba "activo" sin grabar nada; ahora se
                // reconstruye al tamaño nuevo, igual que con el device perdido.
                if !window_mode && !lost && !resized {
                    break;
                }
                let why = if lost {
                    "device D3D perdido"
                } else if resized {
                    "cambio de tamaño"
                } else {
                    "otra ventana del juego"
                };
                log::info!("replay: reconstruyendo la captura ({why})");
                retargeting = retargeted;
            }
            Err(e) => {
                if last_err.as_deref() != Some(e.as_str()) {
                    log::warn!("replay: no se pudo construir la captura ({target}): {e}");
                    last_err = Some(e.clone());
                }
                // Fallo al (re)construir. Si aún no habíamos arrancado es un fallo inicial: en
                // monitor es definitivo (se reporta y se sale); en ventana se deja armado y se
                // espera a que el juego sea capturable. Si ya habíamos arrancado (reconstrucción
                // tras device-lost o reconexión), se reintenta en ambos modos: el device puede
                // tardar en volver tras un TDR.
                if !announced {
                    if !window_mode {
                        let _ = ready.send(Err(e));
                        break;
                    }
                    let _ = ready.send(Ok(()));
                    announced = true;
                }
            }
        }
        if wait_or_stop(&stop, Duration::from_millis(400)) {
            break;
        }
    }

    unsafe { CoUninitialize() };
}

// Duerme hasta `dur` en pasos cortos; devuelve true si se pidió parar mientras tanto, para
// que el bucle de espera del replay reaccione rápido a stop_replay.
fn wait_or_stop(stop: &Arc<AtomicBool>, dur: Duration) -> bool {
    let step = Duration::from_millis(50);
    let mut waited = Duration::ZERO;
    while waited < dur {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(step);
        waited += step;
    }
    stop.load(Ordering::SeqCst)
}

// Cierra un pipeline de replay: primero las fuentes (WGC + audio) y solo después se suelta
// el pipeline, para que el flush final del audio vea las colas completas.
fn teardown_replay(mut pipe: ReplayPipeline) {
    pipe.capture.stop();
    for track in &mut pipe.audio_tracks {
        track.stop();
    }
    drop(pipe);
}

enum CaptureSession {
    Wgc {
        frame_pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
        token: i64,
    },
    Dxgi(DxgiCapture),
}

impl CaptureSession {
    fn start(&self) -> Result<()> {
        match self {
            CaptureSession::Wgc { session, .. } => session.StartCapture(),
            CaptureSession::Dxgi(_) => Ok(()),
        }
    }

    fn stop(&mut self) {
        match self {
            CaptureSession::Wgc { frame_pool, session, token } => {
                let _ = frame_pool.RemoveFrameArrived(*token);
                let _ = session.Close();
                let _ = frame_pool.Close();
            }
            CaptureSession::Dxgi(dxgi) => dxgi.stop(),
        }
    }
}

struct DxgiCapture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DxgiCapture {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct ReplayPipeline {
    _device: ID3D11Device,
    _manager: IMFDXGIDeviceManager,
    // fps objetivo: lo usa el bombeo para la cadencia CFR (cfr_pts/fps_interval).
    fps: u32,
    // None cuando el handler ya escribe NV12 de salida (FeedCtx::direct).
    converter: Option<IMFTransform>,
    encoder: IMFTransform,
    encoder_name: String,
    encoder_diagnostics: EncoderRuntimeDiagnostics,
    // None => encoder síncrono por software (no genera eventos): se bombea distinto.
    enc_events: Option<IMFMediaEventGenerator>,
    nv12_pool: Vec<IMFSample>,
    nv12_next: std::cell::Cell<usize>,
    converter_provides: bool,
    // Solo en el camino software: lleva el frame BGRA de GPU a CPU para alimentar
    // los MFT por software (que no leen texturas D3D).
    sw: Option<SwReadback>,
    // Solo en hardware: el buffer de MF que envuelve cada textura del anillo y del cartel, creado
    // una vez. Cada entrega lleva su propio IMFSample ligero: el encoder asíncrono retiene la
    // muestra y un frame duplicado se entrega varias veces seguidas.
    input_buffers: Vec<(ID3D11Texture2D, IMFMediaBuffer)>,
    capture: CaptureSession,
    rx: mpsc::Receiver<(SendTex, i64, u64)>,
    // Contexto del ring BGRA (lo comparte con el handler): el worker lee `seq` para
    // detectar frames stale (ring reciclado mientras esperaban en cola).
    feed: Arc<FeedCtx>,
    // Tiempo absoluto (WGC) del primer frame de vídeo bombeado: i64::MIN = aún sin
    // establecer. Las pistas de audio lo leen para rebasarse al mismo origen que el
    // vídeo (ver run_pump_async/sync y los AudioSink de más abajo).
    video_base: Arc<AtomicI64>,
    audio_tracks: Vec<audio::TrackHandle>,
    // Cartel "fuera de foco" (solo modo ventana): se compone una vez al minimizar y se
    // codifica en lugar de los frames congelados. `tex` es su lienzo BGRA de salida.
    card: Option<Card>,
    // Ventana del juego (modo Aplicación) para consultar el minimizado con IsIconic, sin
    // recorrer todas las ventanas (EnumWindows) en el hilo de bombeo. 0 = sin ventana.
    game_hwnd: isize,
    // Lo marca el handler de frames cuando la ventana cambia de tamaño: el bombeo sale y el
    // hilo de replay reconstruye el pipeline al nuevo tamaño.
    size_changed: Arc<AtomicBool>,
    // Lo marca el worker del encoder cuando el device D3D se pierde (TDR/reset de GPU): el
    // bombeo sale y el hilo de replay reconstruye el pipeline con un device nuevo (§4.4).
    device_lost: Arc<AtomicBool>,
    // Lo marca FocusState (modo ventana) cuando la ventana rastreada dejó de ser capturable
    // pero el juego tiene ahora OTRA ventana visible distinta: el bombeo sale y el bucle de
    // replay reconstruye la captura contra la nueva ventana (relevo launcher → juego, o
    // recreación de la ventana al alternar fullscreen), en vez de quedarse mostrando el
    // cartel sobre una ventana muerta o capturando la equivocada.
    retarget: Arc<AtomicBool>,
}

#[derive(Default)]
struct EncoderRuntimeDiagnostics {
    input_error_logged: AtomicBool,
    input_stalled_logged: AtomicBool,
    output_error_logged: AtomicBool,
}

fn log_encoder_runtime_error_once(
    flag: &AtomicBool,
    encoder: &str,
    stage: &str,
    error: &windows::core::Error,
) {
    if !flag.swap(true, Ordering::Relaxed) {
        let code = error.code().0 as u32;
        log::error!(
            "encoder runtime: encoder={encoder:?} stage={stage} failed HRESULT=0x{code:08X} ({error})"
        );
    }
}
unsafe impl Send for ReplayPipeline {}
// Se comparte por referencia entre el hilo de pacing y el worker del encoder (thread::scope
// en run_pump_async). Es sound porque durante el bombeo cada campo no-Sync lo toca UN solo
// hilo: el worker usa converter/nv12_pool/nv12_next/sw/encoder/enc_events; el pacing usa rx.
// Los campos compartidos (video_base, size_changed) son atómicos; feed.seq se lee/escribe
// por atómicos entre worker y handler. Ver run_pump_async.
unsafe impl Sync for ReplayPipeline {}

struct Card {
    overlay: crate::overlay::OutOfFocusCard,
    tex: ID3D11Texture2D,
    nv12: Option<CardNv12>,
}

// Con el anillo en NV12, Direct2D no puede leer el último frame: se pasa a BGRA (`snapshot`) para
// componer el cartel y el cartel compuesto vuelve a NV12 para el encoder. Solo al minimizar.
struct CardNv12 {
    snapshot: ID3D11Texture2D,
    tex: ID3D11Texture2D,
    to_bgra: VideoBlt,
    to_nv12: VideoBlt,
}

impl Card {
    fn compose(&self, last: &ID3D11Texture2D) -> Result<()> {
        match &self.nv12 {
            None => self.overlay.render(last, &self.tex),
            Some(n) => {
                n.to_bgra.blt(last, &n.snapshot)?;
                self.overlay.render(&n.snapshot, &self.tex)?;
                n.to_nv12.blt(&self.tex, &n.tex)
            }
        }
    }

    // Textura que se entrega al encoder (o al conversor).
    fn frame(&self) -> &ID3D11Texture2D {
        self.nv12.as_ref().map_or(&self.tex, |n| &n.tex)
    }
}

fn build_card(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    (w, h): (u32, u32),
    fps: u32,
    nv12: bool,
    text: &str,
) -> Result<Card> {
    let overlay = crate::overlay::OutOfFocusCard::new(device, w, h, text)?;
    let mut bgra = create_bgra_textures(device, w, h, if nv12 { 2 } else { 1 })?;
    let tex = bgra.pop().ok_or_else(null_out)?;
    let nv12 = if nv12 {
        let snapshot = bgra.pop().ok_or_else(null_out)?;
        let yuv = scaler::yuv_color_space(h);
        let to_bgra = VideoBlt::new(device, ctx, (w, h), (w, h), fps, yuv, scaler::RGB_FULL, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        to_bgra.add_targets(std::slice::from_ref(&snapshot))?;
        let out = scaler::create_nv12_targets(device, w, h, 1)?.pop().ok_or_else(null_out)?;
        let to_nv12 = VideoBlt::new(device, ctx, (w, h), (w, h), fps, scaler::RGB_FULL, yuv, DXGI_FORMAT_NV12)?;
        to_nv12.add_targets(std::slice::from_ref(&out))?;
        Some(CardNv12 { snapshot, tex: out, to_bgra, to_nv12 })
    } else {
        None
    };
    Ok(Card { overlay, tex, nv12 })
}

struct SwReadback {
    ctx: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
}

// Device D3D11 con soporte BGRA (obligatorio para el interop de WGC) y de vídeo (lo exige
// Media Foundation para codificar por hardware compartiendo el device), más su equivalente
// WinRT IDirect3DDevice, que es lo que consume el frame pool.
fn create_device() -> Result<(ID3D11Device, IDirect3DDevice)> {
    create_device_on(None)
}

fn create_device_on(adapter: Option<&IDXGIAdapter>) -> Result<(ID3D11Device, IDirect3DDevice)> {
    let mut device: Option<ID3D11Device> = None;
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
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
    wrap_winrt_device(device)
}

fn wrap_winrt_device(device: ID3D11Device) -> Result<(ID3D11Device, IDirect3DDevice)> {
    let dxgi: IDXGIDevice = device.cast()?;
    // Prioridad de scheduling GPU máxima para este device (dentro de nuestro proceso).
    let _ = unsafe { dxgi.SetGPUThreadPriority(7) };
    let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
    let d3d_device: IDirect3DDevice = inspectable.cast()?;
    Ok((device, d3d_device))
}

fn adapter_luid_for_device(device: &ID3D11Device) -> Result<LUID> {
    let dxgi: IDXGIDevice = device.cast()?;
    unsafe { Ok(dxgi.GetAdapter()?.GetDesc()?.AdapterLuid) }
}

struct DxgiTarget {
    device: ID3D11Device,
    output: windows::Win32::Graphics::Dxgi::IDXGIOutput,
    width: u32,
    height: u32,
    hwnd: isize,
    monitor: isize,
}

fn prepare_dxgi(target: &str) -> Result<DxgiTarget> {
    let (hmon, hwnd, width, height) = if target == "window" {
        let hwnd = resolve_game_window().ok_or_else(|| {
            windows::core::Error::new(
                windows::core::HRESULT(0x80004005u32 as i32),
                "No hay ventana de juego para capturar",
            )
        })?;
        let hmon = dxgi::monitor_for_window(hwnd);
        let (width, height) = dxgi::window_capture_size(hwnd)?;
        (hmon, hwnd.0 as isize, width, height)
    } else {
        let hmon = resolve_monitor(target).ok_or_else(|| {
            windows::core::Error::new(windows::core::HRESULT(0x80070002u32 as i32), "Monitor no encontrado")
        })?;
        let (width, height) = dxgi::monitor_capture_size(hmon)?;
        (hmon, 0, width, height)
    };
    let found = dxgi::find_output(hmon)?;
    let device = dxgi::create_device_on_adapter(&found.adapter)?;
    // Abrir y soltar la duplicación aquí detecta RDP / sesión sin output antes de montar
    // el encoder; el hilo de captura la vuelve a abrir.
    {
        let mut probe = dxgi::Duplicator::open(&device, found.output.clone())?;
        if let Ok(Some(_)) = probe.acquire(200) {
            probe.release();
        }
    }
    Ok(DxgiTarget {
        device,
        output: found.output,
        width,
        height,
        hwnd,
        monitor: hmon.0 as isize,
    })
}

fn ingest_captured_texture(
    feed: &FeedCtx,
    tex: &ID3D11Texture2D,
    t: i64,
    selector: &SlotSelector,
    interval: i64,
    stats: &Stats,
    blt_err_logged: &AtomicBool,
) {
    if !selector.keep(t, interval) {
        return;
    }
    let counter = feed.next.fetch_add(1, Ordering::Relaxed) as u64;
    let idx = counter as usize % feed.ring.len();
    let dst = feed.ring[idx].clone();
    let written = match &feed.direct {
        Some(d) => match d.blt(tex, &dst) {
            Ok(()) => true,
            Err(e) => {
                if !blt_err_logged.swap(true, Ordering::Relaxed) {
                    log::warn!("captura: fallo del procesador de vídeo: {e:?}");
                }
                false
            }
        },
        None => {
            unsafe { feed.ctx.CopyResource(&dst, tex) };
            true
        }
    };
    if written {
        // Publica el contador DESPUÉS de escribir: el worker que vea este seq sabe
        // que el contenido ya está.
        feed.seq[idx].store(counter, Ordering::Release);
        let _ = feed.tx.send((SendTex(dst), t, counter));
    }
    stats.frames.fetch_add(1, Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
fn start_dxgi_capture(
    device: ID3D11Device,
    output: windows::Win32::Graphics::Dxgi::IDXGIOutput,
    feed: Arc<FeedCtx>,
    stats: Arc<Stats>,
    selector: Arc<SlotSelector>,
    interval: i64,
    fps: u32,
    width: u32,
    height: u32,
    detect_resize: bool,
    size_changed: Arc<AtomicBool>,
    device_lost: Arc<AtomicBool>,
    blt_err_logged: Arc<AtomicBool>,
    hwnd: isize,
    monitor: isize,
) -> Result<DxgiCapture> {
    // Copia intermedia BGRA con BIND_SHADER_RESOURCE: la textura de DuplicateOutput no
    // siempre sirve como input del Video Processor, y además hay que soltar el frame
    // (ReleaseFrame) antes del siguiente Acquire. En modo ventana el scratch es el
    // recorte del cliente, no el monitor entero.
    let scratch = create_bgra_textures(&device, width, height, 1)?
        .pop()
        .ok_or_else(null_out)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = stop.clone();
    let handle = std::thread::Builder::new()
        .name("flashback-dxgi".into())
        .spawn(move || {
            contain_panic("dxgi", || {
                run_dxgi_capture(
                    device, output, feed, stats, selector, interval, fps, width, height,
                    detect_resize, size_changed, device_lost, blt_err_logged, scratch, stop_t,
                    hwnd, monitor,
                )
            })
        })
        .map_err(|e| windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), e.to_string()))?;
    Ok(DxgiCapture { stop, handle: Some(handle) })
}

#[allow(clippy::too_many_arguments)]
fn run_dxgi_capture(
    device: ID3D11Device,
    output: windows::Win32::Graphics::Dxgi::IDXGIOutput,
    feed: Arc<FeedCtx>,
    stats: Arc<Stats>,
    selector: Arc<SlotSelector>,
    interval: i64,
    fps: u32,
    width: u32,
    height: u32,
    detect_resize: bool,
    size_changed: Arc<AtomicBool>,
    device_lost: Arc<AtomicBool>,
    blt_err_logged: Arc<AtomicBool>,
    scratch: ID3D11Texture2D,
    stop: Arc<AtomicBool>,
    hwnd: isize,
    monitor: isize,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _mmcss = MmcssTask::new("Capture");
    let timeout_ms = ((fps_interval(fps) / 20_000) as u32).clamp(1, 16);
    let mut duplicator = match dxgi::Duplicator::open(&device, output) {
        Ok(d) => d,
        Err(e) => {
            log::error!("captura DXGI: no se pudo duplicar el output: {e:?}");
            device_lost.store(true, Ordering::SeqCst);
            unsafe { CoUninitialize() };
            return;
        }
    };
    let ctx = feed.ctx.clone();
    let mut lost_retries = 0u32;
    let window_mode = hwnd != 0;
    let hwnd = HWND(hwnd as *mut _);
    let monitor = HMONITOR(monitor as *mut _);

    while !stop.load(Ordering::SeqCst)
        && !size_changed.load(Ordering::Relaxed)
        && !device_lost.load(Ordering::Relaxed)
    {
        if window_mode {
            if dxgi::monitor_for_window(hwnd).0 != monitor.0 {
                size_changed.store(true, Ordering::Relaxed);
                break;
            }
            if detect_resize {
                if let Ok((cw, ch)) = dxgi::window_capture_size(hwnd) {
                    if size_changed_enough(width, height, cw, ch) {
                        size_changed.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
        match duplicator.acquire(timeout_ms) {
            Ok(Some(frame)) => {
                lost_retries = 0;
                if window_mode {
                    stats.width.store(width, Ordering::Relaxed);
                    stats.height.store(height, Ordering::Relaxed);
                    if dxgi::window_is_capturable(hwnd) {
                        if let Some(copied) = crop_window_to_scratch(
                            &ctx, &scratch, &frame, hwnd, monitor, width, height,
                        ) {
                            if copied {
                                ingest_captured_texture(
                                    &feed, &scratch, frame.time_hns, &selector, interval, &stats, &blt_err_logged,
                                );
                            }
                        }
                    }
                    // Minimizada, oculta o fuera de este monitor: no se ingiere frame nuevo.
                    // El pump retiene el último y, en Instant Replay, el cartel de fuera de foco.
                } else {
                    stats.width.store(frame.width, Ordering::Relaxed);
                    stats.height.store(frame.height, Ordering::Relaxed);
                    if detect_resize {
                        let cw = frame.width & !1;
                        let ch = frame.height & !1;
                        if cw >= 2 && ch >= 2 && size_changed_enough(width, height, cw, ch) {
                            duplicator.release();
                            size_changed.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    if copy_monitor_frame(&ctx, &scratch, &frame, width, height) {
                        ingest_captured_texture(
                            &feed, &scratch, frame.time_hns, &selector, interval, &stats, &blt_err_logged,
                        );
                    }
                }
                duplicator.release();
            }
            Ok(None) => {}
            Err(e) if dxgi::is_access_lost(&e) => {
                lost_retries += 1;
                log::warn!("captura DXGI: ACCESS_LOST, reabriendo duplicación ({lost_retries})");
                std::thread::sleep(Duration::from_millis(50));
                if duplicator.recreate().is_err() && lost_retries >= 40 {
                    device_lost.store(true, Ordering::SeqCst);
                    break;
                }
            }
            Err(e) => {
                if device_removed(&device) {
                    device_lost.store(true, Ordering::SeqCst);
                    break;
                }
                log::warn!("captura DXGI: AcquireNextFrame falló: {e:?}");
                std::thread::sleep(Duration::from_millis(8));
            }
        }
    }
    unsafe { CoUninitialize() };
}

fn copy_monitor_frame(
    ctx: &ID3D11DeviceContext,
    scratch: &ID3D11Texture2D,
    frame: &dxgi::AcquiredFrame,
    width: u32,
    height: u32,
) -> bool {
    if frame.width < width || frame.height < height {
        return false;
    }
    if frame.width == width && frame.height == height {
        unsafe { ctx.CopyResource(scratch, &frame.tex) };
        return true;
    }
    let src_box = windows::Win32::Graphics::Direct3D11::D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width,
        bottom: height,
        back: 1,
    };
    unsafe {
        ctx.CopySubresourceRegion(scratch, 0, 0, 0, 0, &frame.tex, 0, Some(&src_box));
    }
    true
}

fn crop_window_to_scratch(
    ctx: &ID3D11DeviceContext,
    scratch: &ID3D11Texture2D,
    frame: &dxgi::AcquiredFrame,
    hwnd: HWND,
    monitor: HMONITOR,
    width: u32,
    height: u32,
) -> Option<bool> {
    let client = dxgi::window_client_screen(hwnd)?;
    let rc = dxgi::monitor_rect(monitor).ok()?;
    let (src_x, src_y, crop_w, crop_h) =
        method::crop_on_monitor(client, (rc.left, rc.top, rc.right, rc.bottom))?;
    let copy_w = crop_w.min(width).min(frame.width.saturating_sub(src_x));
    let copy_h = crop_h.min(height).min(frame.height.saturating_sub(src_y));
    if copy_w < 2 || copy_h < 2 {
        return Some(false);
    }
    let src_box = windows::Win32::Graphics::Direct3D11::D3D11_BOX {
        left: src_x,
        top: src_y,
        front: 0,
        right: src_x + copy_w,
        bottom: src_y + copy_h,
        back: 1,
    };
    unsafe {
        ctx.CopySubresourceRegion(scratch, 0, 0, 0, 0, &frame.tex, 0, Some(&src_box));
    }
    Some(true)
}

// Núcleo del pipeline de codificación compartido por el Instant Replay y la grabación
// manual: WGC + conversor + encoder + bombeo. La diferencia entre modos es solo el destino
// de los paquetes (ring buffer vs muxer en directo) y las pistas de audio, que cablea cada
// llamador. audio_tracks vuelve vacío; el llamador lo rellena.
struct PipelineCore {
    pipe: ReplayPipeline,
    out_w: u32,
    out_h: u32,
    bitrate: u32,
    video_base: Arc<AtomicI64>,
}

#[allow(clippy::too_many_arguments)]
fn build_pipeline_core(
    stats: &Arc<Stats>,
    target: &str,
    fps: u32,
    factor: f64,
    resolution: u32,
    encoder_pref: &str,
    capture_method: &str,
    window_mode: bool,
    card_text: Option<&str>,
    // El Instant Replay reconstruye el pipeline si la ventana cambia de tamaño; la grabación
    // manual no (mantiene el tamaño inicial, WGC recorta), así que desactiva la detección.
    detect_resize: bool,
) -> Result<PipelineCore> {
    ensure_mf();
    let pref = parse_pref(capture_method);
    let borderless = wgc_borderless_supported(method::os_build());
    let mut backend = resolve_backend(pref);

    let mut item: Option<GraphicsCaptureItem> = None;
    let mut d3d_device: Option<IDirect3DDevice> = None;
    let mut dxgi_output: Option<windows::Win32::Graphics::Dxgi::IDXGIOutput> = None;
    let mut dxgi_hwnd = 0isize;
    let mut dxgi_monitor = 0isize;
    let device;
    let width;
    let height;
    let mut size = windows::Graphics::SizeInt32 { Width: 0, Height: 0 };

    if backend == Backend::Dxgi {
        match prepare_dxgi(target) {
            Ok(dxgi_target) => {
                device = dxgi_target.device;
                dxgi_output = Some(dxgi_target.output);
                width = dxgi_target.width;
                height = dxgi_target.height;
                dxgi_hwnd = dxgi_target.hwnd;
                dxgi_monitor = dxgi_target.monitor;
                size.Width = width as i32;
                size.Height = height as i32;
            }
            Err(e) => {
                log::warn!("captura: Desktop Duplication no disponible ({e:?}); se usa WGC");
                backend = Backend::Wgc;
                let capture_item = resolve_target_item(target).map_err(|s| {
                    windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), s)
                })?;
                let (dev, winrt) = create_device()?;
                device = dev;
                d3d_device = Some(winrt);
                size = capture_item.Size()?;
                size.Width = size.Width.max(2) & !1;
                size.Height = size.Height.max(2) & !1;
                width = size.Width as u32;
                height = size.Height as u32;
                item = Some(capture_item);
            }
        }
    } else {
        let capture_item = resolve_target_item(target).map_err(|s| {
            windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), s)
        })?;
        let (dev, winrt) = create_device()?;
        device = dev;
        d3d_device = Some(winrt);
        // NV12/H.264 exigen dimensiones PARES. La ventana de un juego puede tener tamaño
        // impar (a diferencia de un monitor), lo que daba MF_E_INVALIDMEDIATYPE. Se redondea
        // a par hacia abajo y el frame pool se crea a ese tamaño (recorta ≤1px, imperceptible).
        size = capture_item.Size()?;
        size.Width = size.Width.max(2) & !1;
        size.Height = size.Height.max(2) & !1;
        width = size.Width as u32;
        height = size.Height as u32;
        item = Some(capture_item);
    }

    log::info!(
        "captura: backend={} preferencia={capture_method} objetivo={target} {width}x{height} borde_wgc={}",
        match backend { Backend::Wgc => "WGC", Backend::Dxgi => "DXGI" },
        if borderless { "ocultable" } else { "no ocultable" }
    );

    let adapter_luid = adapter_luid_for_device(&device)?;
    // Captura a nativo (width/height); el conversor escala al objetivo (out_*), que es
    // la resolución codificada y guardada. El bitrate se calcula sobre la salida.
    let (out_w, out_h) = output_dims(width, height, resolution);
    let bitrate = target_bitrate(out_w, out_h, fps, factor);

    // Device manager compartido (zero-copy GPU) y device protegido para multihilo.
    let mut token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
    let manager = manager.ok_or_else(null_out)?;
    unsafe { manager.ResetDevice(&device, token)? };
    let ctx = unsafe { device.GetImmediateContext()? };
    if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
        let _ = unsafe { mt.SetMultithreadProtected(true) };
    }

    // Encoder primero: si no hay H.264 por hardware (o se fuerza), cae a software
    // (MFT síncrono, codifica en CPU). El resto del pipeline se adapta a ese modo.
    // El encoder trabaja ya en la resolución de salida (out_*).
    let (encoder, enc_events, encoder_name) =
        build_encoder(&manager, adapter_luid, out_w, out_h, fps, bitrate, encoder_pref)?;
    let software = enc_events.is_none();

    // En hardware, el handler de WGC convierte y escala cada frame directo a NV12 de salida con el
    // procesador de vídeo de D3D11 (scaler.rs) y el encoder lo toma tal cual. Si el driver no lo
    // ofrece, o en software, el handler copia el BGRA a nativo y el worker lo convierte con el MFT.
    let direct = if software || force_mft_converter() {
        None
    } else {
        let yuv = scaler::yuv_color_space(out_h);
        match VideoBlt::new(&device, &ctx, (width, height), (out_w, out_h), fps, scaler::RGB_FULL, yuv, DXGI_FORMAT_NV12) {
            Ok(v) => Some(v),
            Err(e) => {
                log::warn!("captura: sin procesador de vídeo D3D11 ({e:?}), se usa el conversor MFT");
                None
            }
        }
    };

    let converter = if direct.is_some() {
        None
    } else {
        Some(build_converter(
            if software { None } else { Some(&manager) },
            width,
            height,
            out_w,
            out_h,
            fps,
        )?)
    };

    // Pool de salidas NV12 (a resolución de salida) para el conversor si no las provee
    // él: GPU en el camino hardware, memoria de sistema en el software.
    let converter_provides = match &converter {
        Some(c) => unsafe {
            c.GetOutputStreamInfo(0)?.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0
        },
        None => false,
    };
    // El worker convierte de a un frame por vez y lo entrega al encoder; el buffer que
    // absorbe los stalls es el anillo (más abajo), no este pool. Basta con cubrir los
    // frames que retiene NVENC en vuelo + margen del round-robin.
    let nv12_pool = if converter.is_none() || converter_provides {
        Vec::new()
    } else if software {
        create_nv12_cpu_samples(out_w, out_h, 16)?
    } else {
        create_nv12_samples(&device, out_w, out_h, 12)?
    };

    // Readback GPU→CPU solo en software: textura de staging + un handle al contexto
    // inmediato (compartido y protegido para multihilo) para volcar cada frame BGRA.
    let sw = if software {
        Some(SwReadback {
            ctx: unsafe { device.GetImmediateContext()? },
            staging: create_staging_bgra(&device, width, height)?,
            width,
            height,
        })
    } else {
        None
    };

    // Anillo de FrameArrived: el handler escribe ahí cada frame (NV12 de salida o BGRA nativo)
    // y lo manda al hilo de bombeo. En hardware es además el buffer que absorbe los stalls de
    // GPU: el pacing encola referencias a estas texturas hacia el worker, así que debe caber
    // ~cap frames en vuelo + latest + margen (si no, el handler sobreescribiría una textura aún
    // encolada). El software no desacopla (bombeo síncrono), 10 basta.
    let ring_len = if software { 10 } else { enc_buffer_frames(fps) + 12 };
    let ring = match &direct {
        Some(d) => {
            let ring = scaler::create_nv12_targets(&device, out_w, out_h, ring_len)?;
            d.add_targets(&ring)?;
            ring
        }
        None => create_bgra_textures(&device, width, height, ring_len)?,
    };
    let (tx, rx) = mpsc::channel::<(SendTex, i64, u64)>();
    // seq[i] = u64::MAX hasta la primera escritura; luego el contador global de esa escritura.
    let seq = (0..ring_len).map(|_| AtomicU64::new(u64::MAX)).collect();
    let direct_mode = direct.is_some();
    let feed = Arc::new(FeedCtx {
        ctx,
        ring,
        direct,
        next: AtomicUsize::new(0),
        seq,
        tx,
    });

    // Límite de FPS: descartar frames antes de la copia GPU y del canal para no
    // codificar de más (clave para los perfiles ligeros tipo 480p/20 FPS).
    let interval = fps_interval(fps);
    // El frame pool se crea a un tamaño fijo (width/height). Si la ventana crece (p. ej. un
    // juego que pasa a fullscreen/borderless tras armarse el replay), WGC recorta a la
    // esquina superior izquierda de ese tamaño viejo. Al detectar el cambio se marca y el
    // bombeo sale para que el hilo reconstruya el pipeline al nuevo tamaño. Un monitor no
    // cambia de tamaño, así que esto solo afecta a la captura por ventana.
    let size_changed = Arc::new(AtomicBool::new(false));
    let device_lost = Arc::new(AtomicBool::new(false));
    let selector = Arc::new(SlotSelector::new());
    let stats = stats.clone();
    let blt_err_logged = Arc::new(AtomicBool::new(false));

    let capture = if backend == Backend::Dxgi {
        let output = dxgi_output.ok_or_else(null_out)?;
        CaptureSession::Dxgi(start_dxgi_capture(
            device.clone(),
            output,
            feed.clone(),
            stats.clone(),
            selector,
            interval,
            fps,
            width,
            height,
            detect_resize,
            size_changed.clone(),
            device_lost.clone(),
            blt_err_logged,
            dxgi_hwnd,
            dxgi_monitor,
        )?)
    } else {
        let d3d_device = d3d_device.ok_or_else(null_out)?;
        let item = item.ok_or_else(null_out)?;
        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        // Windows 11 solo permite quitar el borde amarillo de WGC si antes se pidió el acceso
        // "sin borde"; sin esa petición, SetIsBorderRequired(false) falla.
        request_borderless_access();
        let session = frame_pool.CreateCaptureSession(&item)?;
        disable_capture_border(&session);
        set_capture_rate(&session, fps);

        let feed_h = feed.clone();
        let size_changed_h = size_changed.clone();
        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |pool, _| {
                ensure_handler_priority();
                if let Some(pool) = pool.as_ref() {
                    if let Ok(frame) = pool.TryGetNextFrame() {
                        if let Ok(s) = frame.ContentSize() {
                            stats.width.store(s.Width.max(0) as u32, Ordering::Relaxed);
                            stats.height.store(s.Height.max(0) as u32, Ordering::Relaxed);
                            if detect_resize {
                                let cw = (s.Width.max(0) as u32) & !1;
                                let ch = (s.Height.max(0) as u32) & !1;
                                if cw >= 2 && ch >= 2 && size_changed_enough(width, height, cw, ch) {
                                    size_changed_h.store(true, Ordering::Relaxed);
                                    let _ = frame.Close();
                                    return Ok(());
                                }
                            }
                        }
                        let t = frame.SystemRelativeTime().map(|x| x.Duration).unwrap_or(0);
                        if let Ok(surface) = frame.Surface() {
                            if let Ok(access) = surface.cast::<IDirect3DDxgiInterfaceAccess>() {
                                if let Ok(tex) =
                                    unsafe { access.GetInterface::<ID3D11Texture2D>() }
                                {
                                    ingest_captured_texture(
                                        &feed_h, &tex, t, &selector, interval, &stats, &blt_err_logged,
                                    );
                                }
                            }
                        }
                        let _ = frame.Close();
                    }
                }
                Ok(())
            },
        );
        let token = frame_pool.FrameArrived(&handler)?;
        CaptureSession::Wgc { frame_pool, session, token }
    };

    // El encoder ya inició streaming al construirse: así Auto puede recuperarse
    // también si falla BEGIN_STREAMING/START_OF_STREAM. Aquí arranca el conversor.
    unsafe {
        if let Some(c) = &converter {
            c.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        }
    }

    // Origen temporal del vídeo (escala WGC): lo fija el bombeo al emitir el primer frame.
    // Las pistas de audio (que cablea el llamador) se rebasan contra él para compartir el cero.
    let video_base = Arc::new(AtomicI64::new(i64::MIN));

    // Cartel "fuera de foco": solo en modo ventana con texto (el Instant Replay lo usa; la
    // grabación manual pasa None). Si Direct2D falla, se sigue sin cartel.
    let card = if let (true, Some(text)) = (window_mode, card_text) {
        let dims = if direct_mode { (out_w, out_h) } else { (width, height) };
        match build_card(&device, &feed.ctx, dims, fps, direct_mode, text) {
            Ok(card) => Some(card),
            Err(e) => {
                log::warn!("overlay: no se pudo crear el cartel de fuera de foco: {e:?}");
                None
            }
        }
    } else {
        None
    };
    // Se resuelve una sola vez aquí (fuera del hilo de bombeo): la ventana principal del
    // juego es estable mientras exista; minimizar/restaurar no cambia su HWND.
    let game_hwnd = if window_mode {
        resolve_game_window().map(|h| h.0 as isize).unwrap_or(0)
    } else {
        0
    };

    let mut input_buffers = Vec::new();
    if !software {
        for tex in feed.ring.iter().chain(card.as_ref().map(|c| c.frame())) {
            input_buffers.push((tex.clone(), surface_buffer(tex)?));
        }
    }

    capture.start()?;

    let pipe = ReplayPipeline {
        _device: device,
        _manager: manager,
        fps,
        converter,
        encoder,
        encoder_name,
        encoder_diagnostics: EncoderRuntimeDiagnostics::default(),
        enc_events,
        nv12_pool,
        nv12_next: std::cell::Cell::new(0),
        converter_provides,
        sw,
        input_buffers,
        capture,
        rx,
        feed,
        video_base: video_base.clone(),
        audio_tracks: Vec::new(),
        card,
        game_hwnd,
        size_changed,
        device_lost,
        retarget: Arc::new(AtomicBool::new(false)),
    };
    Ok(PipelineCore { pipe, out_w, out_h, bitrate, video_base })
}

// Instant Replay: monta el núcleo del pipeline hacia el ring buffer y cablea las pistas de
// audio con ReplayAudioSink (AAC directo al ring, rebasado contra video_base).
#[allow(clippy::too_many_arguments)]
fn build_replay(
    buffer: &Arc<Mutex<ReplayBuffer>>,
    stats: &Arc<Stats>,
    target: &str,
    fps: u32,
    factor: f64,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: &str,
    capture_method: &str,
    window_mode: bool,
    card_text: &str,
) -> Result<ReplayPipeline> {
    let layout = plan_audio(mic, &mic_device);

    let core = build_pipeline_core(
        stats, target, fps, factor, resolution, encoder_pref, capture_method, window_mode,
        Some(card_text), true,
    )?;
    let PipelineCore { mut pipe, out_w, out_h, bitrate, video_base } = core;
    log::info!(
        "replay pipeline ready: encoder={:?}, {}x{}, {fps} fps, bitrate={} kbps",
        pipe.encoder_name,
        out_w,
        out_h,
        bitrate / 1000,
    );

    {
        let mut b = buffer.lock_ok();
        b.begin_segment(out_w, out_h, fps, bitrate);
        b.init_audio(&layout.specs);
        b.recording_segment();
    }

    pipe.audio_tracks = layout.spawn(
        |track| {
            Arc::new(ReplayAudioSink { buffer: buffer.clone(), video_base: video_base.clone(), track })
                as Arc<dyn audio::AudioSink>
        },
        crate::denoise::enabled(),
    );
    Ok(pipe)
}

// Grabación manual: monta el núcleo del pipeline hacia un muxer en directo (LiveMux) y cablea
// las pistas de audio con MuxAudioSink (AAC directo al muxer). Devuelve el pipeline, el muxer
// (para Finalize al parar) y el sink de vídeo (que consume el pump). window_mode=false: sin
// cartel ni resize (funciones exclusivas del Instant Replay).
#[allow(clippy::too_many_arguments)]
fn build_manual(
    stats: &Arc<Stats>,
    target: &str,
    out_dir: &str,
    fps: u32,
    factor: f64,
    resolution: u32,
    mic: bool,
    mic_device: String,
    encoder_pref: &str,
    capture_method: &str,
) -> Result<(ReplayPipeline, Arc<LiveMux>, Arc<dyn VideoPacketSink>)> {
    let layout = plan_audio(mic, &mic_device);

    let core = build_pipeline_core(
        stats, target, fps, factor, resolution, encoder_pref, capture_method, false, None, false,
    )?;
    let PipelineCore { mut pipe, out_w, out_h, video_base, .. } = core;
    log::info!(
        "grabación manual pipeline ready: encoder={:?}, {}x{}, {fps} fps",
        pipe.encoder_name,
        out_w,
        out_h,
    );

    let out_path = reserve_clip_path(out_dir);
    let mux = LiveMux::new(out_path, out_w, out_h, layout.specs.clone());

    pipe.audio_tracks = layout.spawn(
        |track| Arc::new(MuxAudioSink::new(mux.clone(), track, video_base.clone())) as Arc<dyn audio::AudioSink>,
        crate::denoise::enabled(),
    );

    let video_sink: Arc<dyn VideoPacketSink> = mux.clone();
    Ok((pipe, mux, video_sink))
}

// true si el device D3D se perdió (TDR, reset de GPU, driver reiniciado). Se consulta solo
// cuando el convert/encode ya falló, para distinguir un fallo transitorio de la pérdida real
// del dispositivo y disparar la reconstrucción del pipeline.
fn device_removed(device: &ID3D11Device) -> bool {
    unsafe { device.GetDeviceRemovedReason().is_err() }
}

// Out-param nulo tras un Create* que devolvió S_OK (driver defectuoso): se propaga como error
// recuperable en vez de romper el hilo con un panic. En el replay dispara la reconstrucción.
fn null_out() -> windows::core::Error {
    windows::core::Error::from_hresult(E_POINTER)
}


// Pistas del clip: la mezcla, las fuentes del modo de audio y el micro si está activo y hay
// dispositivo.
fn plan_audio(mic: bool, mic_device: &str) -> audio::AudioLayout {
    if mic && mic_device.is_empty() {
        log::warn!("audio: micrófono activado pero sin dispositivo seleccionado");
    }
    audio::AudioLayout::plan(mic.then_some(mic_device))
}

// Sink de audio del Instant Replay: empuja directamente al ring buffer (ya en AAC,
// sin pasar por ningún SinkWriter). Se rebasa contra `video_base` para compartir
// origen temporal con los paquetes de vídeo; lo anterior al vídeo se descarta.
struct ReplayAudioSink {
    buffer: Arc<Mutex<ReplayBuffer>>,
    video_base: Arc<AtomicI64>,
    track: usize,
}

impl audio::AudioSink for ReplayAudioSink {
    fn push(&self, data: Vec<u8>, time: i64, dur: i64) {
        let base = self.video_base.load(Ordering::SeqCst);
        // Lo que sonó antes del primer fotograma no tiene sitio en el clip. Acotarlo a 0 apilaba
        // varios paquetes en el mismo instante y retrasaba la pista entera.
        if base == i64::MIN || time < base {
            return;
        }
        let ts = time - base;
        self.buffer.lock_ok().push_audio(self.track, data, ts, dur);
    }

    fn set_user_data(&self, data: Vec<u8>) {
        self.buffer.lock_ok().set_user_data(self.track, data);
    }

    fn set_payload_type(&self, v: u32) {
        self.buffer.lock_ok().set_payload_type(self.track, v);
    }
}

// Sink de audio de la grabación manual: entrega los paquetes AAC (ya codificados por
// build_aac_encoder, igual que el replay) al muxer en directo. Rebasa contra video_base
// como ReplayAudioSink —el PTS de vídeo es CFR sintético con origen en video_base—, así el
// audio comparte el cero con el vídeo. La cabecera del AAC (AudioSpecificConfig + payload
// type) llega por set_user_data/set_payload_type antes del primer paquete y se reenvía una vez.
struct MuxAudioSink {
    mux: Arc<LiveMux>,
    track: usize,
    video_base: Arc<AtomicI64>,
    user_data: Mutex<Vec<u8>>,
    payload_type: AtomicU32,
    header_sent: AtomicBool,
}

impl MuxAudioSink {
    fn new(mux: Arc<LiveMux>, track: usize, video_base: Arc<AtomicI64>) -> MuxAudioSink {
        MuxAudioSink {
            mux,
            track,
            video_base,
            user_data: Mutex::new(Vec::new()),
            payload_type: AtomicU32::new(0),
            header_sent: AtomicBool::new(false),
        }
    }

    fn maybe_send_header(&self) {
        if self.header_sent.load(Ordering::SeqCst) {
            return;
        }
        let ud = self.user_data.lock_ok().clone();
        if ud.is_empty() {
            return;
        }
        self.mux
            .set_audio_header(self.track, ud, self.payload_type.load(Ordering::SeqCst));
        self.header_sent.store(true, Ordering::SeqCst);
    }
}

impl audio::AudioSink for MuxAudioSink {
    fn push(&self, data: Vec<u8>, time: i64, dur: i64) {
        self.maybe_send_header();
        let base = self.video_base.load(Ordering::SeqCst);
        // Lo que sonó antes del primer fotograma no tiene sitio en el clip. Acotarlo a 0 apilaba
        // varios paquetes en el mismo instante y retrasaba la pista entera.
        if base == i64::MIN || time < base {
            return;
        }
        let ts = time - base;
        self.mux.push_audio(self.track, Arc::new(data), ts, dur);
    }

    fn set_user_data(&self, data: Vec<u8>) {
        *self.user_data.lock_ok() = data;
        self.maybe_send_header();
    }

    fn set_payload_type(&self, v: u32) {
        self.payload_type.store(v, Ordering::SeqCst);
    }
}

fn run_pump(
    pipe: &ReplayPipeline,
    stop: &Arc<AtomicBool>,
    sink: &Arc<dyn VideoPacketSink>,
    window_mode: bool,
) {
    if pipe.enc_events.is_some() {
        run_pump_async(pipe, stop, sink, window_mode);
    } else {
        run_pump_sync(pipe, stop, sink, window_mode);
    }
}

// Slots de cadencia transcurridos desde `start` (cada slot dura `interval` en 100 ns).
fn elapsed_slots(start: Instant, interval: i64) -> i64 {
    let hns = (Instant::now().saturating_duration_since(start).as_nanos() as i64) / 100;
    hns / interval.max(1)
}

// Slot de cadencia al que pertenece un frame según su timestamp WGC real (SystemRelativeTime,
// en 100 ns; mismo reloj QPC que Instant, así que no hay deriva de tasa). Redondeo al más
// cercano: fija cada frame a su slot por su TIEMPO de presentación, no por cuándo despierta el
// pump. Eso elimina el batido de muestreo (dup+drop periódico) que producía los micro-tirones.
// `base` = timestamp del primer frame emitido (slot 0).
fn time_slot(time: i64, base: i64, interval: i64) -> i64 {
    let d = time - base;
    if d <= 0 {
        0
    } else {
        (d + interval / 2) / interval.max(1)
    }
}

// Umbral de "stall real": si el reloj de pared se adelanta este nº de slots respecto al último
// frame recibido, la pantalla está congelada (WGC no entrega frames en escenas estáticas) y
// rellenamos con duplicados para no vaciar el ring. Por debajo, la cadencia la marca solo el
// timestamp del frame. Se deja holgura (>2) para no interferir con fuentes a menos fps que el
// clip, cuyo hueco natural entre frames es de ~2 slots (p. ej. juego a 30 en clip de 60).
const STALL_SLOTS: i64 = 3;

// Espera de cadencia: por debajo de un periodo de frame para no quemar CPU ni perder
// slots. Con timeBeginPeriod(1) activo el sleep es preciso a ~1 ms.
fn pace_sleep(interval: i64) -> Duration {
    let ms = (interval / 20_000).clamp(1, 8);
    Duration::from_millis(ms as u64)
}

// Alimenta una muestra NV12 al encoder asíncrono, drenando su salida y reintentando si
// rechaza la entrada (NOTACCEPTING). Devuelve true si el encoder la aceptó.
fn feed_encoder_async(
    enc: &IMFTransform,
    nv12: &IMFSample,
    sink: &Arc<dyn VideoPacketSink>,
    seq_grabbed: &mut bool,
    pts_fifo: &mut VecDeque<i64>,
    encoder_name: &str,
    diagnostics: &EncoderRuntimeDiagnostics,
) -> bool {
    for _ in 0..64 {
        match unsafe { enc.ProcessInput(0, nv12, 0) } {
            Ok(()) => return true,
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                let n = drain_encoder_output(
                    enc,
                    sink,
                    seq_grabbed,
                    pts_fifo,
                    encoder_name,
                    diagnostics,
                )
                .unwrap_or(0);
                if n == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            Err(error) => {
                log_encoder_runtime_error_once(
                    &diagnostics.input_error_logged,
                    encoder_name,
                    "ProcessInput",
                    &error,
                );
                return false;
            }
        }
    }
    if !diagnostics.input_stalled_logged.swap(true, Ordering::Relaxed) {
        let code = MF_E_NOTACCEPTING.0 as u32;
        log::warn!(
            "encoder runtime: encoder={encoder_name:?} stage=ProcessInput remained MF_E_NOTACCEPTING for 64 attempts (HRESULT=0x{code:08X})"
        );
    }
    false
}

// Bombeo del encoder por hardware (MFT asíncrono), DESACOPLADO en dos hilos para que la
// GPU de un juego a pantalla completa no congele la cadencia del clip:
//
//  - Hilo de pacing (este): drena WGC para mantener el "último frame BGRA", lleva la
//    cadencia CFR dirigida por reloj y ENVÍA la referencia BGRA al worker por un canal.
//    NO toca la GPU (ni convert ni encode), así que ningún stall de GPU lo congela.
//  - Hilo worker (run_encoder_thread): hace el convert BGRA→NV12 y el ProcessInput (ambos
//    trabajos de GPU, en un solo hilo para no competir por el device entre sí), y drena la
//    salida al ring. Bajo carga el ProcessInput se bloquea cientos de ms: se absorbe como
//    latencia en la cola (buffer BGRA), no como bajón de fps.
//
// `inflight` acota la cola a ~300 ms de frames: si el worker se atrasa más, el pacing
// descarta el slot avanzando el reloj (hueco de 1 frame, degradación suave). El PTS se
// asigna aquí, contra el reloj de pared, de modo que el vídeo sigue sincronizado con el
// audio aunque el worker emita con retardo.
fn run_pump_async(
    pipe: &ReplayPipeline,
    stop: &Arc<AtomicBool>,
    sink: &Arc<dyn VideoPacketSink>,
    window_mode: bool,
) {
    let fps = pipe.fps;
    let interval = fps_interval(fps).max(1);
    let cap = enc_buffer_frames(fps);

    // Canal pacing→worker (lleva frames BGRA crudos) y contador en vuelo (backpressure).
    let (tx, rx) = mpsc::channel::<SendItem>();
    let inflight = Arc::new(AtomicUsize::new(0));

    // thread::scope: el worker toma prestado &pipe (Sync) y se une al cerrar el scope, así
    // las texturas BGRA en vuelo (del ring de pipe) siguen vivas mientras el worker las usa.
    std::thread::scope(|s| {
        let inflight_w = inflight.clone();
        s.spawn(move || {
            contain_panic("encoder", || run_encoder_thread(pipe, sink, stop, rx, inflight_w))
        });

        // Seguimiento de minimizado y composición del cartel "fuera de foco" (ver FocusState).
        let mut foc = FocusState::new();
        // Última textura BGRA real de WGC (y el contador de su slot en el ring, para que el
        // worker detecte si se recicló); se duplica en los slots sin frame nuevo.
        let mut latest: Option<ID3D11Texture2D> = None;
        let mut latest_seq: u64 = u64::MAX;
        // Cadencia: t0_time (timestamp WGC del primer frame) ancla la rejilla CFR al reloj real
        // del juego; t0 (Instant) es solo la red para congelados. `emitted` es el último slot
        // emitido y `emitted_pts` su PTS (monotonía en la frontera con el cartel).
        let mut t0_time: Option<i64> = None;
        let mut t0: Option<Instant> = None;
        let mut emitted: i64 = -1;
        let mut emitted_pts: i64 = -1;
        // Petición de keyframe pendiente: viaja con el próximo frame ENVIADO (no con uno
        // descartado), para que la transición cartel↔juego abra siempre un GOP nuevo.
        let mut pending_key = false;

        while !stop.load(Ordering::SeqCst)
        && !pipe.size_changed.load(Ordering::Relaxed)
        && !pipe.device_lost.load(Ordering::Relaxed)
        && !pipe.retarget.load(Ordering::Relaxed)
    {
            foc.poll(window_mode, pipe);

            // Drenar la cola sin bloquear: solo nos quedamos con el frame más reciente; el
            // resto se descarta porque estamos remuestreando a una cadencia fija.
            loop {
                match pipe.rx.try_recv() {
                    Ok(f) => {
                        foc.note_real_frame(&f.0 .0, f.1);
                        if !foc.minimized {
                            latest = Some(f.0 .0);
                            latest_seq = f.2;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            }

            if foc.take_force_key() {
                pending_key = true;
            }

            if foc.minimized {
                // Suspender la cadencia CFR: el puntero de slot avanza con el reloj pero no
                // codificamos duplicados (evita un golpe al restaurar). El cartel cubre el
                // tramo a baja cadencia, anclando su PTS a la rejilla de slots.
                if let Some(start) = t0 {
                    emitted = emitted.max(elapsed_slots(start, interval));
                }
                // card_due() avanza su reloj interno como efecto secundario, así que solo se
                // consulta cuando hay hueco en la cola (si no, perderíamos cartelitos).
                if inflight.load(Ordering::Relaxed) < cap && foc.card_due().is_some() {
                    if let Some(c) = pipe.card.as_ref() {
                        let slot = emitted + 1;
                        let pts = cfr_pts(slot, fps).max(emitted_pts + 1);
                        inflight.fetch_add(1, Ordering::Relaxed);
                        let force_key = std::mem::take(&mut pending_key);
                        // El cartel no vive en el ring: seq=MAX => el worker no lo valida.
                        let item = SendItem { tex: c.frame().clone(), pts, force_key, seq: u64::MAX };
                        if tx.send(item).is_err() {
                            break;
                        }
                        emitted = slot;
                        emitted_pts = pts;
                    }
                }
            } else if let Some(src) = latest.clone() {
                // La cadencia la marca el TIMESTAMP real del frame (time_slot), no el reloj de
                // pared: cada frame cae en su slot por su tiempo de presentación, eliminando el
                // batido de muestreo (micro-tirones). El reloj de pared solo actúa de red en
                // stalls reales (pantalla congelada): si se adelanta >=STALL_SLOTS, rellena con
                // duplicados para no vaciar el ring. El ancla (t0) se fija DESPUÉS del primer
                // envío: NVENC inicializa su sesión de forma perezosa en el primer ProcessInput
                // (~200 ms) y ese arranque lo absorbe la cola, no un backlog de duplicados.
                let cur = match t0_time {
                    Some(base) => {
                        let frame_slot = time_slot(foc.last_time, base, interval);
                        let wall = t0.map_or(frame_slot, |s| elapsed_slots(s, interval));
                        if wall - frame_slot >= STALL_SLOTS { wall - 1 } else { frame_slot }
                    }
                    None => emitted + 1,
                };
                // Red de seguridad: el pacing ya no toca la GPU (el convert vive en el
                // worker), así que no debería atrasarse; si aun así lo hiciera, resincroniza
                // para no desincronizar el audio.
                if cur - emitted > fps as i64 {
                    emitted = cur - 1;
                    emitted_pts = emitted_pts.max(cfr_pts(emitted, fps));
                }

                // Un frame por slot vencido. Si la cola está llena (worker saturado >~cap
                // frames), se descarta el slot avanzando el reloj: hueco de 1 frame en vez
                // de un corte. El envío es solo clonar la referencia BGRA (cero GPU).
                while emitted < cur {
                    let slot = emitted + 1;
                    let pts = cfr_pts(slot, fps).max(emitted_pts + 1);
                    if inflight.load(Ordering::Relaxed) >= cap {
                        emitted = slot;
                        emitted_pts = pts;
                        continue;
                    }
                    inflight.fetch_add(1, Ordering::Relaxed);
                    let force_key = std::mem::take(&mut pending_key);
                    let item = SendItem { tex: src.clone(), pts, force_key, seq: latest_seq };
                    if tx.send(item).is_err() {
                        break;
                    }
                    emitted = slot;
                    emitted_pts = pts;
                    if t0_time.is_none() {
                        // Primer frame enviado: fija el origen temporal del vídeo (escala WGC)
                        // para que el audio, rebasado contra video_base, comparta el cero con el
                        // vídeo; t0_time ancla la rejilla CFR al timestamp y t0 el reloj de red.
                        pipe.video_base.store(foc.last_time, Ordering::SeqCst);
                        t0_time = Some(foc.last_time);
                        t0 = Some(Instant::now());
                    }
                }
            }

            std::thread::sleep(pace_sleep(interval));
        }

        // Cierra el canal: el worker ve Disconnected y sale; el scope hace join al cerrar.
        drop(tx);
    });
}

// Worker del encoder (thread::scope, toma prestado &pipe): recibe frames BGRA crudos del
// pacing, hace el convert BGRA→NV12 y el ProcessInput bloqueante (ambos trabajos de GPU
// AQUÍ, en un solo hilo, para no competir por el device con la cadencia), y vuelca la
// salida al ring. Así el hilo del reloj no toca la GPU y no se congela cuando el juego la
// satura: los stalls se absorben como latencia en la cola (buffer BGRA), no como bajón.
fn run_encoder_thread(
    pipe: &ReplayPipeline,
    sink: &Arc<dyn VideoPacketSink>,
    stop: &Arc<AtomicBool>,
    rx: mpsc::Receiver<SendItem>,
    inflight: Arc<AtomicUsize>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let _mmcss = MmcssTask::new("Capture");
    let encoder = &pipe.encoder;
    let events = match pipe.enc_events.as_ref() {
        Some(e) => e,
        None => {
            log::warn!("replay: hilo encoder async sin eventos, abortando");
            return;
        }
    };
    let mut need: i32 = 0;
    let mut seq_grabbed = false;
    // Timestamps de entrada en orden de alimentación: como el encoder va en Baseline (sin
    // reordenar), la N-ésima salida corresponde al N-ésimo timestamp aquí.
    let mut pts_fifo: VecDeque<i64> = VecDeque::new();
    let mut convert_err_logged = false;
    // Frame ya recibido del canal mientras se esperaba, pendiente de procesar.
    let mut next: Option<SendItem> = None;

    while !stop.load(Ordering::SeqCst)
        && !pipe.size_changed.load(Ordering::Relaxed)
        && !pipe.device_lost.load(Ordering::Relaxed)
    {
        // Drenar eventos del encoder asíncrono sin bloquear (créditos + salida).
        loop {
            let ev = unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) };
            let ev = match ev {
                Ok(ev) => ev,
                Err(_) => break,
            };
            let et = unsafe { ev.GetType().unwrap_or(0) };
            if et == ME_TRANSFORM_NEED_INPUT {
                need += 1;
            } else if et == ME_TRANSFORM_HAVE_OUTPUT {
                let _ = drain_encoder_output(
                    encoder,
                    sink,
                    &mut seq_grabbed,
                    &mut pts_fifo,
                    &pipe.encoder_name,
                    &pipe.encoder_diagnostics,
                );
            }
        }

        // Con crédito y frames encolados: convertir y alimentar. Tanto el convert como el
        // ProcessInput pueden bloquearse aquí bajo carga de GPU: no pasa nada, no congela al
        // pacing; la cola BGRA absorbe el retardo.
        let mut did = false;
        while need > 0 {
            let item = match next.take() {
                Some(item) => item,
                None => match rx.try_recv() {
                    Ok(item) => item,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                },
            };
            inflight.fetch_sub(1, Ordering::Relaxed);
            // Frame stale: mientras esperaba en cola, el handler recicló su slot del ring
            // (cola llena sostenida bajo carga). Su textura ya tiene contenido "del futuro";
            // descártalo (hueco limpio de 1 frame) en vez de encodear ese frame erróneo.
            if item.seq != u64::MAX
                && pipe.feed.seq[item.seq as usize % pipe.feed.ring.len()]
                    .load(Ordering::Acquire)
                    != item.seq
            {
                continue;
            }
            let nv12 = match convert_frame(pipe, &item.tex, item.pts) {
                Ok(Some(s)) => s,
                Ok(None) => continue,
                Err(e) => {
                    // Device D3D perdido (TDR/reset de GPU): marca la pérdida para que el pump
                    // salga y el hilo de replay reconstruya el pipeline con un device nuevo
                    // (§4.4). Cualquier otro fallo se reporta una sola vez y se sigue.
                    if device_removed(&pipe._device) {
                        log::warn!("replay: device D3D perdido (convert), reconstruyendo");
                        pipe.device_lost.store(true, Ordering::Relaxed);
                        return;
                    }
                    if !convert_err_logged {
                        log::warn!("replay: fallo del conversor: {e:?}");
                        convert_err_logged = true;
                    }
                    continue;
                }
            };
            if item.force_key {
                force_keyframe(encoder);
            }
            if feed_encoder_async(
                encoder,
                &nv12,
                sink,
                &mut seq_grabbed,
                &mut pts_fifo,
                &pipe.encoder_name,
                &pipe.encoder_diagnostics,
            ) {
                pts_fifo.push_back(item.pts);
                did = true;
            } else if device_removed(&pipe._device) {
                log::warn!("replay: device D3D perdido (encoder), reconstruyendo");
                pipe.device_lost.store(true, Ordering::Relaxed);
                return;
            }
            need -= 1;
        }

        // Sin trabajo. Con crédito del encoder lo que falta es un frame: se espera en el canal
        // hasta que llegue (despierta en cuanto el pacing lo envía) en vez de sondear cada
        // milisegundo, que era la mayor parte del gasto de CPU con la pantalla quieta. Sin crédito
        // se sigue sondeando: un GetEvent bloqueante no se podría interrumpir al parar.
        if !did {
            if need > 0 && next.is_none() {
                match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(item) => next = Some(item),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

// Bombeo del encoder por software (MFT síncrono, sin eventos): misma cadencia CFR
// dirigida por reloj que el camino hardware, pero codificando de forma síncrona un
// frame por slot vencido (duplicando el último cuando no hay frame nuevo).
fn run_pump_sync(
    pipe: &ReplayPipeline,
    stop: &Arc<AtomicBool>,
    sink: &Arc<dyn VideoPacketSink>,
    window_mode: bool,
) {
    let fps = pipe.fps;
    let interval = fps_interval(fps).max(1);
    let mut seq_grabbed = false;
    let mut pts_fifo: VecDeque<i64> = VecDeque::new();
    let mut foc = FocusState::new();
    let mut latest: Option<ID3D11Texture2D> = None;
    let mut t0_time: Option<i64> = None;
    let mut t0: Option<Instant> = None;
    let mut emitted: i64 = -1;
    let mut emitted_pts: i64 = -1;

    while !stop.load(Ordering::SeqCst)
        && !pipe.size_changed.load(Ordering::Relaxed)
        && !pipe.device_lost.load(Ordering::Relaxed)
        && !pipe.retarget.load(Ordering::Relaxed)
    {
        foc.poll(window_mode, pipe);

        loop {
            match pipe.rx.try_recv() {
                Ok(f) => {
                    foc.note_real_frame(&f.0 .0, f.1);
                    if !foc.minimized {
                        latest = Some(f.0 .0);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }

        if foc.take_force_key() {
            force_keyframe(&pipe.encoder);
        }

        if foc.minimized {
            if let Some(start) = t0 {
                emitted = emitted.max(elapsed_slots(start, interval));
            }
            if foc.card_due().is_some() {
                if let Some(c) = pipe.card.as_ref() {
                    let slot = emitted + 1;
                    let pts = cfr_pts(slot, fps).max(emitted_pts + 1);
                    encode_one(pipe, sink, c.frame(), pts, &mut seq_grabbed, &mut pts_fifo);
                    emitted = slot;
                    emitted_pts = pts;
                }
            }
        } else if let Some(src) = latest.clone() {
            // Cadencia anclada al timestamp real del frame (sin batido); el reloj de pared solo
            // rellena duplicados en congelados reales (>=STALL_SLOTS sin frame nuevo).
            let cur = match t0_time {
                Some(base) => {
                    let frame_slot = time_slot(foc.last_time, base, interval);
                    let wall = t0.map_or(frame_slot, |s| elapsed_slots(s, interval));
                    if wall - frame_slot >= STALL_SLOTS { wall - 1 } else { frame_slot }
                }
                None => {
                    pipe.video_base.store(foc.last_time, Ordering::SeqCst);
                    t0_time = Some(foc.last_time);
                    t0 = Some(Instant::now());
                    emitted + 1
                }
            };
            // Si el encoder software no sostiene la tasa, no acumular retraso sin fin:
            // saltar cerca del slot actual descartando duplicados (CFR best-effort, solo
            // en sobrecarga). A perfiles ligeros (p. ej. 480p/20) no ocurre.
            if cur - emitted > fps as i64 {
                emitted = cur - 1;
                emitted_pts = emitted_pts.max(cfr_pts(emitted, fps));
            }
            while emitted < cur {
                let slot = emitted + 1;
                let pts = cfr_pts(slot, fps).max(emitted_pts + 1);
                encode_one(pipe, sink, &src, pts, &mut seq_grabbed, &mut pts_fifo);
                emitted = slot;
                emitted_pts = pts;
            }
        }

        std::thread::sleep(pace_sleep(interval));
    }
}

// Codifica un frame BGRA con un PTS sintético ya calculado (cadencia CFR): BGRA→NV12 y
// entrega al encoder, drenando su salida al ring. El PTS llega ya monotónico desde el
// bombeo, así que aquí no se rebasa nada.
fn encode_one(
    pipe: &ReplayPipeline,
    sink: &Arc<dyn VideoPacketSink>,
    bgra: &ID3D11Texture2D,
    pts: i64,
    seq_grabbed: &mut bool,
    pts_fifo: &mut VecDeque<i64>,
) {
    let nv12 = match convert_frame(pipe, bgra, pts) {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(_) => {
            // Device D3D perdido (TDR/reset): marca la pérdida para que el pump síncrono
            // salga y el hilo de replay reconstruya con un device nuevo (§4.4).
            if device_removed(&pipe._device) {
                log::warn!("replay: device D3D perdido (convert sw), reconstruyendo");
                pipe.device_lost.store(true, Ordering::Relaxed);
            }
            return;
        }
    };

    let mut fed_ok = false;
    let mut hard_input_error = false;
    for _ in 0..64 {
        match unsafe { pipe.encoder.ProcessInput(0, &nv12, 0) } {
            Ok(()) => {
                fed_ok = true;
                break;
            }
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                let _ = drain_encoder_output(
                    &pipe.encoder,
                    sink,
                    seq_grabbed,
                    pts_fifo,
                    &pipe.encoder_name,
                    &pipe.encoder_diagnostics,
                );
            }
            Err(error) => {
                hard_input_error = true;
                log_encoder_runtime_error_once(
                    &pipe.encoder_diagnostics.input_error_logged,
                    &pipe.encoder_name,
                    "ProcessInput",
                    &error,
                );
                if device_removed(&pipe._device) {
                    pipe.device_lost.store(true, Ordering::Relaxed);
                }
                break;
            }
        }
    }
    if fed_ok {
        pts_fifo.push_back(pts);
        let _ = drain_encoder_output(
            &pipe.encoder,
            sink,
            seq_grabbed,
            pts_fifo,
            &pipe.encoder_name,
            &pipe.encoder_diagnostics,
        );
    } else if !hard_input_error
        && !pipe.encoder_diagnostics.input_stalled_logged.swap(true, Ordering::Relaxed)
    {
        let code = MF_E_NOTACCEPTING.0 as u32;
        log::warn!(
            "encoder runtime: encoder={:?} stage=ProcessInput remained MF_E_NOTACCEPTING for 64 attempts (HRESULT=0x{code:08X})",
            pipe.encoder_name,
        );
    }
}

// Seguimiento de "fuera de foco" para el bombeo del replay: detecta cuándo el juego está
// minimizado (sin ventana capturable) y compone una sola vez el cartel a partir del
// último frame real. Mientras siga minimizado, `card_due` marca cuándo emitir el cartel.
// Cadencia del cartel: estático, así que con pocos frames basta para ocupar el tiempo en
// el clip y mantener keyframes. ~2 fps (coste ínfimo).
const CARD_INTERVAL: Duration = Duration::from_millis(500);

struct FocusState {
    minimized: bool,
    last_min_check: std::time::Instant,
    last_tex: Option<ID3D11Texture2D>,
    last_time: i64,
    t_anchor: std::time::Instant,
    card_ready: bool,
    last_card_emit: std::time::Instant,
    // El próximo frame codificado debe forzar un IDR. Se activa al entrar y al salir de
    // "fuera de foco" para que la transición cartel↔juego no arrastre referencias (evita
    // ghosting) y para poder empezar el clip justo en el cambio de escena.
    force_key: bool,
}

impl FocusState {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            minimized: false,
            last_min_check: now,
            last_tex: None,
            last_time: 0,
            t_anchor: now,
            card_ready: false,
            last_card_emit: now,
            force_key: false,
        }
    }

    fn note_real_frame(&mut self, tex: &ID3D11Texture2D, time: i64) {
        self.last_tex = Some(tex.clone());
        self.last_time = time;
        self.t_anchor = std::time::Instant::now();
    }

    fn poll(&mut self, window_mode: bool, pipe: &ReplayPipeline) {
        if !window_mode || self.last_min_check.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_min_check = std::time::Instant::now();

        // Re-target principal (barato, sin EnumWindows): si el proceso de la ventana que
        // capturamos ya no es el juego en primer plano rastreado, rearmamos contra la ventana
        // correcta. Cubre el launcher dejado abierto: el replay se armó sobre él y, al abrir el
        // juego encima (aunque el launcher siga VISIBLE detrás, en fullscreen), el foreground
        // pasa al juego, que es otro PID. Tras un rearme la ventana capturada pertenece a ese
        // PID, así que en juego normal esto coincide y no dispara nada.
        if let Some(want) = crate::detect::current_game_pid() {
            if window_pid(pipe.game_hwnd) != Some(want) {
                pipe.retarget.store(true, Ordering::Relaxed);
                return;
            }
        }

        let now_min = window_minimized(pipe.game_hwnd);

        // Fallback para swaps de ventana con el MISMO PID (recreación al alternar fullscreen):
        // la ventana rastreada dejó de ser capturable pero el juego tiene otra ventana visible
        // distinta. resolve_game_window() salta ventanas minimizadas, así que un alt-tab real
        // (única ventana del juego, minimizada) devuelve None y conserva el cartel.
        if now_min {
            if let Some(hwnd) = resolve_game_window() {
                if hwnd.0 as isize != pipe.game_hwnd {
                    pipe.retarget.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }

        if now_min && !self.minimized {
            // Transición a minimizado: componer el cartel del último frame real.
            self.card_ready = false;
            if let (Some(c), Some(src)) = (pipe.card.as_ref(), self.last_tex.as_ref()) {
                match c.compose(src) {
                    Ok(()) => {
                        self.card_ready = true;
                        self.force_key = true;
                        // Emitir el primero de inmediato.
                        self.last_card_emit = std::time::Instant::now() - CARD_INTERVAL;
                    }
                    Err(e) => log::warn!("overlay: fallo al componer el cartel: {e:?}"),
                }
            }
        } else if !now_min && self.minimized {
            // Vuelta al juego: el primer frame real arranca un GOP nuevo.
            self.force_key = true;
        }
        self.minimized = now_min;
    }

    // Devuelve el timestamp (escala WGC) del cartel si toca emitirlo, o None.
    fn card_due(&mut self) -> Option<i64> {
        if !self.minimized || !self.card_ready || self.last_card_emit.elapsed() < CARD_INTERVAL {
            return None;
        }
        self.last_card_emit = std::time::Instant::now();
        let dt = (self.t_anchor.elapsed().as_nanos() as i64) / 100;
        Some(self.last_time + dt)
    }

    // True una sola vez tras una transición: el llamador debe forzar un keyframe antes
    // del siguiente ProcessInput.
    fn take_force_key(&mut self) -> bool {
        std::mem::take(&mut self.force_key)
    }
}

// ¿La ventana del juego está minimizada (u oculta)? Consulta barata por HWND, sin recorrer
// todas las ventanas; pensada para llamarse desde el hilo de bombeo. 0 = sin ventana.
fn window_minimized(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return true;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    unsafe { IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() }
}

// PID dueño de una ventana (0 = sin ventana o HWND ya destruida). Consulta O(1) por HWND, sin
// recorrer ventanas; la usa FocusState para comparar el proceso capturado con el juego rastreado.
fn window_pid(hwnd_raw: isize) -> Option<u32> {
    if hwnd_raw == 0 {
        return None;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

// Pide al encoder que el siguiente frame de salida sea un IDR (best-effort vía ICodecAPI).
fn force_keyframe(enc: &IMFTransform) {
    if let Ok(codec) = enc.cast::<ICodecAPI>() {
        let _ = unsafe { codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &variant_u32(1)) };
    }
}

// Muestra NV12 para el encoder, con su tiempo ya fijado. Si el anillo ya es NV12 de salida
// (FeedCtx::direct) es la propia textura; si no, pasa por el conversor (síncrono) y devuelve
// None cuando este no produjo salida para esta entrada.
//
// Tras un ProcessInput hay que drenar con ProcessOutput **hasta** MF_E_TRANSFORM_
// NEED_MORE_INPUT; si no, el MFT se queda "con salida pendiente" y rechaza el
// siguiente input con NOTACCEPTING (justo lo que pasaba a partir del 2º frame).
fn convert_frame(
    pipe: &ReplayPipeline,
    tex: &ID3D11Texture2D,
    time: i64,
) -> Result<Option<IMFSample>> {
    let in_sample = input_sample(pipe, tex, time)?;
    let Some(converter) = pipe.converter.as_ref() else {
        return Ok(Some(in_sample));
    };
    unsafe { converter.ProcessInput(0, &in_sample, 0)? };

    let mut result: Option<IMFSample> = None;
    loop {
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        if !pipe.converter_provides {
            let idx = pipe.nv12_next.get();
            pipe.nv12_next.set((idx + 1) % pipe.nv12_pool.len().max(1));
            out.pSample = ManuallyDrop::new(Some(pipe.nv12_pool[idx].clone()));
        }
        let mut status = 0u32;
        let hr = unsafe { converter.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
        let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
        match hr {
            Ok(()) => {
                if result.is_none() {
                    if let Some(s) = taken {
                        unsafe {
                            s.SetSampleTime(time)?;
                            s.SetSampleDuration(166_667)?;
                        }
                        result = Some(s);
                    }
                }
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
            Err(e) => return Err(e),
        }
    }
    Ok(result)
}

// Muestra que envuelve una textura del anillo o del cartel sin copiarla (zero-copy GPU); en
// software la baja a memoria de sistema por staging.
fn input_sample(pipe: &ReplayPipeline, tex: &ID3D11Texture2D, time: i64) -> Result<IMFSample> {
    if let Some(sw) = &pipe.sw {
        return readback_argb(sw, tex, time);
    }
    let buffer = match pipe.input_buffers.iter().find(|(t, _)| t.as_raw() == tex.as_raw()) {
        Some((_, b)) => b.clone(),
        None => surface_buffer(tex)?,
    };
    unsafe {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(166_667)?;
        Ok(sample)
    }
}

#[cfg(test)]
static FORCE_MFT_CONVERTER: AtomicBool = AtomicBool::new(false);

fn force_mft_converter() -> bool {
    #[cfg(test)]
    return FORCE_MFT_CONVERTER.load(Ordering::SeqCst);
    #[cfg(not(test))]
    false
}

fn surface_buffer(tex: &ID3D11Texture2D) -> Result<IMFMediaBuffer> {
    unsafe {
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
        let len = buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?;
        buffer.SetCurrentLength(len)?;
        Ok(buffer)
    }
}

// Vuelca la textura BGRA de GPU a una muestra ARGB32 en memoria de sistema vía una
// textura de staging (CPU read). Solo en el camino software; aquí sí hay copia
// GPU→CPU porque los MFT por software no leen texturas D3D.
fn readback_argb(sw: &SwReadback, bgra: &ID3D11Texture2D, time: i64) -> Result<IMFSample> {
    let stride = sw.width as usize * 4;
    let total = stride * sw.height as usize;
    unsafe {
        sw.ctx.CopyResource(&sw.staging, bgra);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        sw.ctx
            .Map(&sw.staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let buffer = MFCreateMemoryBuffer(total as u32)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        for row in 0..sw.height as usize {
            let src = (map.pData as *const u8).add(row * map.RowPitch as usize);
            std::ptr::copy_nonoverlapping(src, ptr.add(row * stride), stride);
        }
        buffer.Unlock()?;
        buffer.SetCurrentLength(total as u32)?;
        sw.ctx.Unmap(&sw.staging, 0);

        let in_sample = MFCreateSample()?;
        in_sample.AddBuffer(&buffer)?;
        in_sample.SetSampleTime(time)?;
        in_sample.SetSampleDuration(166_667)?;
        Ok(in_sample)
    }
}

fn drain_encoder_output(
    enc: &IMFTransform,
    sink: &Arc<dyn VideoPacketSink>,
    seq_grabbed: &mut bool,
    pts_fifo: &mut VecDeque<i64>,
    encoder_name: &str,
    diagnostics: &EncoderRuntimeDiagnostics,
) -> Result<usize> {
    let mut drained = 0usize;
    loop {
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        let mut status = 0u32;
        let hr = unsafe { enc.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
        match hr {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
            Err(error) => {
                log_encoder_runtime_error_once(
                    &diagnostics.output_error_logged,
                    encoder_name,
                    "ProcessOutput",
                    &error,
                );
                return Err(error);
            }
        }

        if !*seq_grabbed {
            if let Ok(mt) = unsafe { enc.GetOutputCurrentType(0) } {
                if let Some(h) = blob(&mt, &MF_MT_MPEG_SEQUENCE_HEADER) {
                    sink.set_seq_header(h);
                    *seq_grabbed = true;
                }
            }
        }

        let sample = unsafe { ManuallyDrop::take(&mut out.pSample) };
        if let Some(sample) = sample {
            if let Some((data, enc_time, dur, key)) = read_sample(&sample) {
                // Fallback de cabecera de secuencia: muchos encoders por hardware no
                // exponen MF_MT_MPEG_SEQUENCE_HEADER en su tipo de salida y entregan el
                // SPS/PPS en banda (Annex B) dentro del keyframe. Sin esa cabecera el
                // sink MP4 no puede escribir el `avcC` (MF_E_SINK_HEADERS_NOT_FOUND),
                // así que la extraemos del propio bitstream. Se intenta en cada paquete
                // (no solo en los keyframe) porque algunos encoders entregan el SPS/PPS
                // en un paquete de configuración aparte; solo corre hasta lograrlo.
                if !*seq_grabbed {
                    let ps = extract_param_sets(&data);
                    if !ps.is_empty() {
                        sink.set_seq_header(ps);
                        *seq_grabbed = true;
                    }
                }
                // El tiempo real lo pone el FIFO de entrada; el del encoder solo
                // sirve de respaldo si por algún motivo el FIFO se vaciara.
                let time = pts_fifo.pop_front().unwrap_or(enc_time);
                sink.push_video(data, time, dur, key);
                drained += 1;
            }
        }
    }
    Ok(drained)
}

fn read_sample(sample: &IMFSample) -> Option<(Vec<u8>, i64, i64, bool)> {
    unsafe {
        let buf = sample.ConvertToContiguousBuffer().ok()?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut cur)).ok()?;
        let data = std::slice::from_raw_parts(ptr, cur as usize).to_vec();
        let _ = buf.Unlock();
        let time = sample.GetSampleTime().unwrap_or(0);
        let dur = sample.GetSampleDuration().unwrap_or(166_667);
        // Algunos encoders por hardware no marcan MFSampleExtension_CleanPoint en los
        // IDR; sin ese flag el ring buffer nunca reconoce un keyframe y no se puede
        // guardar el replay. Como respaldo, detectamos el IDR (NAL tipo 5) en el
        // bitstream, que es la marca definitiva e independiente del encoder.
        let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) == 1
            || contains_idr(&data);
        Some((data, time, dur, key))
    }
}

// True si el bitstream Annex B contiene una unidad NAL IDR (tipo 5): el inicio de un
// GOP por el que se puede empezar a decodificar (y por tanto a muxear el replay). Todas las
// slices de una imagen IDR son de tipo 5, así que basta con mirar la primera slice (tipos 1-5):
// se para ahí en vez de recorrer el fotograma entero, que se hacía con cada fotograma P.
fn contains_idr(data: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let header_pos = i + 3;
            if header_pos < data.len() {
                match data[header_pos] & 0x1F {
                    5 => return true,
                    1..=4 => return false,
                    _ => {}
                }
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

// Extrae las unidades NAL de parámetros (SPS=7, PPS=8) en Annex B, con su start code,
// de un bitstream H.264, para reconstruir MF_MT_MPEG_SEQUENCE_HEADER cuando el encoder
// no lo expone en su tipo de salida (ver drain_encoder_output). El sink MP4 usa este
// blob para el `avcC`; el formato esperado es exactamente el de la propia transmisión.
fn extract_param_sets(data: &[u8]) -> Vec<u8> {
    let mut starts: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (idx, &s) in starts.iter().enumerate() {
        let header_pos = s + 3;
        if header_pos >= data.len() {
            break;
        }
        // Incluir el 00 inicial del start code de 4 bytes (00 00 00 01) si está presente.
        let sc_start = if s > 0 && data[s - 1] == 0 { s - 1 } else { s };
        let end = match starts.get(idx + 1) {
            Some(&ns) if ns > 0 && data[ns - 1] == 0 => ns - 1,
            Some(&ns) => ns,
            None => data.len(),
        };
        let nal_type = data[header_pos] & 0x1F;
        if nal_type == 7 || nal_type == 8 {
            out.extend_from_slice(&data[sc_start..end]);
        }
    }
    out
}


pub(super) fn create_bgra_textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<ID3D11Texture2D>> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut t: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
        out.push(t.ok_or_else(null_out)?);
    }
    Ok(out)
}

fn create_nv12_samples(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    count: usize,
) -> Result<Vec<IMFSample>> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut t: Option<ID3D11Texture2D> = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
        let tex = t.ok_or_else(null_out)?;
        let buf = unsafe { MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false)? };
        let sample = unsafe { MFCreateSample()? };
        unsafe { sample.AddBuffer(&buf)? };
        out.push(sample);
    }
    Ok(out)
}

// Salidas NV12 en memoria de sistema para el conversor por software (NV12 contiguo:
// plano Y de w*h + plano UV intercalado de w*h/2).
fn create_nv12_cpu_samples(width: u32, height: u32, count: usize) -> Result<Vec<IMFSample>> {
    let size = width * height + (width * height) / 2;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let buf = unsafe { MFCreateMemoryBuffer(size)? };
        let sample = unsafe { MFCreateSample()? };
        unsafe { sample.AddBuffer(&buf)? };
        out.push(sample);
    }
    Ok(out)
}

// Textura de staging BGRA legible por CPU para el readback del camino software.
fn create_staging_bgra(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut t: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.ok_or_else(null_out)
}

fn pack2(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

// Bits por píxel y frame según calidad (bitrate = ancho·alto·fps·factor). A 1080p60: Bajo ≈ 8,
// Medio ≈ 12, Alto ≈ 20, Muy alto ≈ 30, Ultra ≈ 50 Mbps. El replay guarda esos bits en RAM (Alto,
// 5 min ≈ 750 MB). Debe coincidir con qualityFactor() del frontend (estimación de tamaño).
fn bitrate_factor(quality: &str) -> f64 {
    match quality {
        "low" => 0.06,
        "normal" => 0.10,
        "veryhigh" => 0.24,
        "ultra" => 0.40,
        _ => 0.16, // "high" (Alto, por defecto)
    }
}

fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(10, 240)
}

// Techo del bitrate. Por encima no se gana nada visible en un clip y el replay lo paga
// en RAM (a 150 Mbps, un minuto de buffer ya son ~1,1 GB). También deja el pico del VBR (1,75x)
// por debajo de los 300 Mbps que admite H.264 High en los niveles 5.1/5.2, donde caen 1440p/4K.
const MAX_BITRATE: u32 = 150_000_000;

// FPS que cuentan para el bitrate. Hasta 60, todos; por encima crecen con la raíz: a más FPS cada
// fotograma se parece más al anterior y el encoder lo aprovecha, así que 240 FPS no necesitan 4
// veces los bits de 60 (quedan en 2x). Mismo cálculo que effectiveFps() del frontend.
fn effective_fps(fps: u32) -> f64 {
    let f = fps as f64;
    if f <= 60.0 {
        f
    } else {
        60.0 * (f / 60.0).sqrt()
    }
}

// Piso de 1 Mbps: red de seguridad para los combos más ligeros (480p a 20-30 FPS en Bajo o Medio).
fn target_bitrate(width: u32, height: u32, fps: u32, factor: f64) -> u32 {
    let bps = (width as u64 * height as u64) as f64 * effective_fps(fps) * factor;
    (bps as u32).clamp(1_000_000, MAX_BITRATE)
}

// Dimensiones de salida dadas las de captura y un alto objetivo (0 = nativo). Se
// mantiene el aspecto, se redondea a par (NV12/H.264) y NUNCA se hace upscaling:
// si el objetivo es >= al nativo se graba a nativo (subir resolución solo infla el
// archivo sin añadir detalle). El escalado real lo hace el encoder/conversor.
fn output_dims(cap_w: u32, cap_h: u32, target_h: u32) -> (u32, u32) {
    if target_h == 0 || target_h >= cap_h || cap_h == 0 {
        return (cap_w, cap_h);
    }
    let out_h = (target_h & !1).max(2);
    let out_w = ((((cap_w as u64 * out_h as u64) / cap_h as u64) as u32) & !1).max(2);
    (out_w, out_h)
}

// Pide a Windows el acceso a la captura sin borde (Windows.Graphics.Capture.GraphicsCaptureAccess,
// disponible desde Windows 11). Se pide una sola vez por proceso y el resultado queda en caché:
// las sesiones que se reconstruyen después (cambio de tamaño, device perdido) no lo repiten.
// En Windows 10 la API no existe y la petición falla: se registra y se sigue grabando con el
// borde, igual que si Windows deniega el acceso.
fn request_borderless_access() {
    use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
    use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;

    static REQUESTED: Once = Once::new();
    REQUESTED.call_once(|| {
        let result = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
            .and_then(|op| op.get());
        match result {
            Ok(AppCapabilityAccessStatus::Allowed) => {
                log::info!("captura: Windows concedió el acceso a la captura sin borde");
            }
            Ok(status) => {
                let reason = if status == AppCapabilityAccessStatus::NotDeclaredByApp {
                    " (la app empaquetada no declara graphicsCaptureWithoutBorder)"
                } else {
                    ""
                };
                log::warn!(
                    "captura: acceso a la captura sin borde no concedido (estado {}){reason}; se mantiene el borde",
                    status.0
                );
            }
            Err(e) => {
                log::warn!(
                    "captura: no se pudo pedir el acceso a la captura sin borde ({e:?}); se mantiene el borde"
                );
            }
        }
    });
}

// Quita el borde amarillo que WGC dibuja alrededor de lo capturado. Antes se descartaba el
// resultado; ahora se registra y, si la llamada fue bien, se relee la propiedad para confirmar
// que Windows aplicó el cambio.
fn disable_capture_border(session: &GraphicsCaptureSession) {
    match session.SetIsBorderRequired(false) {
        Ok(()) => match session.IsBorderRequired() {
            Ok(false) => log::info!("captura: borde de captura desactivado"),
            Ok(true) => log::warn!(
                "captura: se pidió quitar el borde, pero Windows lo mantiene activo"
            ),
            Err(e) => log::warn!("captura: no se pudo comprobar si el borde sigue activo: {e:?}"),
        },
        Err(e) => log::warn!("captura: no se pudo quitar el borde de captura: {e:?}"),
    }
}

// WGC limita FrameArrived a ~60 Hz por defecto mediante MinUpdateInterval. Lo bajamos a la
// mitad del periodo objetivo para que entregue candidatos de sobra y el limitador clave los
// FPS exactos (y permita >60 en monitores de alta tasa). En Windows 10 la propiedad no
// existe: la llamada falla sin efecto y se mantiene el tope por defecto.
fn set_capture_rate(session: &GraphicsCaptureSession, fps: u32) {
    let dur = (fps_interval(fps) / 2).max(20_000);
    let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: dur });
}

// Umbral para reconstruir la captura por cambio de tamaño de la ventana. Hay juegos que la
// encogen unos píxeles al perder el foco y la recuperan al volver (Valorant sin bordes alterna
// 1920x1080 y 1920x1079): cada alt-tab reconstruía el pipeline, vaciaba el buffer del replay y
// partía la grabación. Por debajo del umbral se sigue con el tamaño actual (WGC recorta o deja
// una línea de 1-2 px); por encima (ventana <-> pantalla completa, otra resolución) sí se rehace.
const RESIZE_TOLERANCE_PX: u32 = 16;

fn size_changed_enough(w: u32, h: u32, new_w: u32, new_h: u32) -> bool {
    w.abs_diff(new_w) > RESIZE_TOLERANCE_PX || h.abs_diff(new_h) > RESIZE_TOLERANCE_PX
}

// Intervalo mínimo (en unidades de 100 ns) entre frames codificados para no superar
// los FPS objetivo. 0 = sin límite. El límite real se aplica descartando frames en el
// handler de captura, antes de tocar la GPU/encoder: menos FPS = menos trabajo.
fn fps_interval(fps: u32) -> i64 {
    if fps == 0 {
        0
    } else {
        10_000_000 / fps as i64
    }
}

// Profundidad de la cola entre el hilo de pacing y el del encoder: ~300 ms de frames.
// Es el margen que absorbe los stalls de ProcessInput de NVENC bajo carga de GPU sin
// congelar la cadencia; más allá se descartan frames sueltos (degradación suave). Se
// acota para limitar la VRAM del pool NV12 (crece con la resolución de salida).
fn enc_buffer_frames(fps: u32) -> usize {
    (fps as usize * 3).div_ceil(10).clamp(6, 24)
}

// PTS absoluto (en unidades de 100 ns) del slot CFR `n` a `fps`. No acumulado:
// se calcula sobre el índice del slot para que no haya deriva aunque 10⁷/fps no sea
// entero (60 → 166666/166667 alternando, media exacta). La duración del sample n es
// cfr_pts(n+1) - cfr_pts(n). Es la cadencia constante que sustituye a los timestamps
// irregulares de WGC: emitimos un frame por slot, duplicando el último si no llegó uno.
fn cfr_pts(slot: i64, fps: u32) -> i64 {
    if fps == 0 {
        0
    } else {
        (slot * 10_000_000) / fps as i64
    }
}

// La cadencia CFR se apoya en sleeps por debajo del periodo de frame (hasta ~4 ms a
// 240 fps). La resolución por defecto del timer de Windows (~15 ms) los volvería muy
// imprecisos, así que subimos la resolución a 1 ms mientras dura la captura y la
// restauramos al salir. Es la práctica estándar en apps multimedia.
struct TimerRes;
impl TimerRes {
    fn new() -> Self {
        unsafe { timeBeginPeriod(1) };
        TimerRes
    }
}
impl Drop for TimerRes {
    fn drop(&mut self) {
        unsafe { timeEndPeriod(1) };
    }
}

// MMCSS: registra el hilo actual en el Multimedia Class Scheduler Service. Sin esto, el hilo
// de bombeo es de prioridad normal y un juego a pantalla completa que satura los núcleos lo
// dejaba sin CPU ~1 s en ráfagas de carga: el reloj de cadencia seguía corriendo y el resync
// tapaba el atraso saltando ~1 s, dejando congelaciones y tirones en el clip. MMCSS le
// garantiza scheduling frente al juego. Se revierte al terminar el hilo. Best-effort: si
// avrt falla, se sigue sin la garantía antes que abortar la captura (CLAUDE.md §4.4).
struct MmcssTask(HANDLE);

impl MmcssTask {
    fn new(task: &str) -> Option<MmcssTask> {
        let name = HSTRING::from(task);
        let mut idx = 0u32;
        match unsafe { AvSetMmThreadCharacteristicsW(PCWSTR(name.as_ptr()), &mut idx) } {
            Ok(h) if !h.is_invalid() => {
                let _ = unsafe { AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH) };
                Some(MmcssTask(h))
            }
            Ok(_) => None,
            Err(e) => {
                log::warn!("mmcss: no se pudo registrar el hilo en '{task}': {e:?}");
                None
            }
        }
    }
}

impl Drop for MmcssTask {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

// El callback FrameArrived de WGC corre en hilos del threadpool del sistema (prioridad
// normal) y hace CopyResource sobre el contexto D3D11 compartido (multihilo-protegido). Si
// el juego lo preempta con ese lock tomado, bloquea al pump aunque este ya sea de alta
// prioridad: una inversión de prioridad que dejaba algún freeze residual de ~1 s. Elevamos
// también ese hilo a MMCSS, una sola vez por hilo del pool (se reutilizan), vía thread-local:
// registrar en cada frame sería caro y se revierte solo al morir el hilo. El bool evita
// reintentar en cada callback si avrt fallara.
thread_local! {
    static HANDLER_MMCSS: std::cell::RefCell<(bool, Option<MmcssTask>)> =
        const { std::cell::RefCell::new((false, None)) };
}

fn ensure_handler_priority() {
    HANDLER_MMCSS.with(|cell| {
        let mut s = cell.borrow_mut();
        if !s.0 {
            s.0 = true;
            s.1 = MmcssTask::new("Capture");
        }
    });
}

// Selección CFR: conserva UN frame por slot sobre la MISMA rejilla `time_slot` que emite el
// pump. La reja anterior avanzaba por su cuenta (umbral con holgura), desfasada de la del pump:
// ese doble cuantizado conservaba frames casi contiguos (pares casi-duplicados, incluidos los
// bursts sub-ms que WGC entrega al presentar dos veces) y saltaba huecos. Eso era el batido que
// se veía al grabar 60 desde juegos a tasa no múltiplo (p. ej. 110 fps). Al quedarnos con el
// primer frame de cada slot nuevo, no puede haber dos frames en el mismo slot y el espaciado
// queda ~uniforme (verificado contra SteelSeries Moments). Un hueco real (juego congelado) hace
// que el slot salte; el pump lo absorbe con su guarda de reloj de pared (STALL_SLOTS).
struct SlotSelector {
    base: AtomicI64,
    // Último slot conservado. i64::MIN = aún sin base (ningún frame visto).
    last_slot: AtomicI64,
}

impl SlotSelector {
    fn new() -> SlotSelector {
        SlotSelector {
            base: AtomicI64::new(0),
            last_slot: AtomicI64::new(i64::MIN),
        }
    }

    // true si `t` (SystemRelativeTime del frame) abre un slot nuevo. WGC serializa el callback,
    // así que no hay carrera real; los atómicos solo aportan la mutabilidad interior que exige Fn.
    fn keep(&self, t: i64, interval: i64) -> bool {
        if interval <= 0 {
            return true;
        }
        if self.last_slot.load(Ordering::Relaxed) == i64::MIN {
            self.base.store(t, Ordering::Relaxed);
            self.last_slot.store(0, Ordering::Relaxed);
            return true;
        }
        let slot = time_slot(t, self.base.load(Ordering::Relaxed), interval);
        if slot > self.last_slot.load(Ordering::Relaxed) {
            self.last_slot.store(slot, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

// VARIANT de tipo VT_UI4 para las propiedades de ICodecAPI (GOP, etc.).
fn variant_u32(val: u32) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = val;
    }
    v
}

fn variant_bool(val: bool) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal =
            windows::Win32::Foundation::VARIANT_BOOL(if val { -1 } else { 0 });
    }
    v
}

// Pico de VBR = 1.75x la media: da margen a las escenas complejas sin disparar el tamaño. Nunca
// pasa de los 300 Mbps de H.264 High 5.1/5.2, lo que admiten los encoders por hardware.
fn peak_bitrate(mean: u32) -> u32 {
    (mean as u64 * 7 / 4).min(300_000_000) as u32
}

// Fija la política de calidad: Peak-Constrained VBR (modo 1) con media/pico, CABAC y
// B-frames=0. Devuelve los ajustes que el encoder rechazó (vacío = todos aceptados).
// Todo best-effort (CLAUDE.md §4.4). IMPORTANTE: debe llamarse ANTES de SetOutputType;
// el encoder H.264 de MF ignora el modo de rate control si se fija después (se queda en
// CBR). B-frames=0 puede salir en la lista de rechazados sin consecuencia (ya es el
// default), por eso no cuenta para detectar "este transform no es el encoder".
fn set_quality_codec_settings(codec: &ICodecAPI, mean_bitrate: u32, gop: u32) -> Vec<&'static str> {
    unsafe {
        let sets: [(&'static str, Result<()>); 6] = [
            ("RateControlMode", codec.SetValue(&CODECAPI_AVEncCommonRateControlMode, &variant_u32(1))),
            ("MeanBitRate", codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &variant_u32(mean_bitrate))),
            ("MaxBitRate", codec.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &variant_u32(peak_bitrate(mean_bitrate)))),
            ("CABAC", codec.SetValue(&CODECAPI_AVEncH264CABACEnable, &variant_bool(true))),
            ("GOPSize", codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &variant_u32(gop))),
            ("BPictureCount", codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &variant_u32(0))),
        ];
        sets.iter().filter(|(_, r)| r.is_err()).map(|(n, _)| *n).collect()
    }
}

// Lee de vuelta el modo de rate control (1=VBR) para confirmar —no suponer— que quedó, y
// registra el resultado. Si el encoder rechazó TODO menos B-frames, es que este transform
// no es el encoder (p. ej. el conversor de color del SinkWriter): no registra (evita ruido).
fn log_encoder_quality(codec: &ICodecAPI, label: &str, mean_bitrate: u32, gop: u32, failed: &[&str]) {
    let real_failed: Vec<&&str> = failed.iter().filter(|n| **n != "BPictureCount").collect();
    if real_failed.len() >= 5 {
        return;
    }
    let mode = unsafe { codec.GetValue(&CODECAPI_AVEncCommonRateControlMode) }
        .ok()
        .map(|v| unsafe { (*v.Anonymous.Anonymous).Anonymous.ulVal });
    if real_failed.is_empty() {
        log::info!("encoder[{label}]: calidad aplicada (VBR mean={mean_bitrate} pico={} gop={gop}); rate control leído={mode:?} (1=VBR)", peak_bitrate(mean_bitrate));
    } else {
        log::warn!("encoder[{label}]: ajustes rechazados {real_failed:?}; rate control leído={mode:?} (1=VBR)");
    }
}

fn clip_filename() -> String {
    let st: SYSTEMTIME = unsafe { GetLocalTime() };
    format!(
        "Flashback_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

// Ruta libre para un clip nuevo, reservada creando el archivo vacío en el acto. El nombre solo
// llega a segundos: dos guardados en el mismo segundo (el atajo pulsado dos veces, o un replay
// guardado justo al empezar una grabación) se pisaban, porque el muxer abre con
// DELETE_IF_EXIST. create_new es atómico, así que tampoco hay carrera entre dos hilos.
fn reserve_clip_path(out_dir: &str) -> String {
    let stem = clip_filename();
    for n in 1..1000u32 {
        let name = if n == 1 { format!("{stem}.mp4") } else { format!("{stem}_{n}.mp4") };
        let path = format!("{out_dir}\\{name}");
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return path,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return path,
        }
    }
    format!("{out_dir}\\{stem}.mp4")
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn livemux_new_segment_continues_after_what_was_written() {
        ensure_mf();
        let path = std::env::temp_dir().join("flashback_livemux_seg.mp4").to_string_lossy().into_owned();
        let mux = LiveMux::new(path.clone(), 1920, 1080, Vec::new());
        let f = 333_333i64;
        for i in 0..3 {
            mux.push_video_bytes(Arc::new(vec![0u8; 8]), i * f, f, i == 0);
        }
        assert_eq!(mux.max_end(), 3 * f);

        mux.new_segment();
        mux.push_video_bytes(Arc::new(vec![0u8; 8]), 0, f, false);
        assert_eq!(mux.max_end(), 3 * f, "un frame que no es keyframe no abre el segmento");
        mux.push_video_bytes(Arc::new(vec![0u8; 8]), 0, f, true);
        mux.push_video_bytes(Arc::new(vec![0u8; 8]), f, f, false);
        assert_eq!(mux.max_end(), 5 * f, "el segmento nuevo sigue tras lo escrito");

        let _ = mux.finalize();
        let _ = std::fs::remove_file(&path);
    }

    fn ring_with(fps: u32, frames: i64, gop: i64) -> ReplayBuffer {
        let mut buf = ReplayBuffer::new(30, 1920, 1080, fps, 4_000_000);
        buf.seq_header = TEST_SEQ.to_vec();
        let f = fps_interval(fps);
        for i in 0..frames {
            buf.push(vec![0u8; 8], i * f, f, i % gop == 0);
        }
        buf
    }

    // La grabación enganchada arranca en el último keyframe del buffer (hasta ~1 GOP antes de
    // pulsar) y recibe desde ahí todo lo que llegue al ring. Sin keyframe no se engancha.
    #[test]
    fn recording_attaches_from_the_last_keyframe() {
        ensure_mf();
        let dir = std::env::temp_dir().join("flashback_attach_test");
        let _ = std::fs::create_dir_all(&dir);
        let dir = dir.to_string_lossy().into_owned();

        let mut empty = ReplayBuffer::new(30, 1920, 1080, 30, 4_000_000);
        empty.push(vec![0u8; 8], 0, 333_333, false);
        assert!(empty.attach_recording(&dir).is_none());

        let mut buf = ring_with(30, 70, 30); // keyframes en 0, 30 y 60
        let path = buf.attach_recording(&dir).expect("hay keyframe");
        let f = fps_interval(30);
        // Pre-roll: frames 60..69 (10 frames desde el último keyframe).
        assert_eq!(buf.recording.as_ref().unwrap().mux.max_end(), 70 * f);
        buf.push(vec![0u8; 8], 70 * f, f, false);
        assert_eq!(buf.recording.as_ref().unwrap().mux.max_end(), 71 * f);

        // Rebuild con otro tamaño: la parte actual se cierra y sigue en un archivo nuevo.
        let first = buf.recording.as_ref().unwrap().mux.clone();
        assert_eq!(first.path(), path);
        buf.begin_segment(1280, 720, 30, 4_000_000);
        buf.recording_segment();
        let rec = buf.recording.take().unwrap();
        assert!(!Arc::ptr_eq(&rec.mux, &first));
        assert_eq!(rec.mux.dims(), (1280, 720));
        let _ = rec.finish();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn contains_idr_stops_at_first_slice() {
        let idr = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 1, 0x68, 0xCE, 0, 0, 1, 0x65, 0x88];
        let p = [0, 0, 0, 1, 0x09, 0xF0, 0, 0, 1, 0x41, 0x9A, 0, 0, 1, 0x65, 0x88];
        let sei_then_idr = [0, 0, 1, 0x06, 0x05, 0x01, 0, 0, 1, 0x25, 0xB8];
        assert!(contains_idr(&idr));
        assert!(!contains_idr(&p));
        assert!(contains_idr(&sei_then_idr));
        assert!(!contains_idr(&[0, 0, 1, 0x67, 0x42]));
    }

    #[test]
    fn clamp_fps_bounds() {
        assert_eq!(clamp_fps(5), 10);
        assert_eq!(clamp_fps(60), 60);
        assert_eq!(clamp_fps(1000), 240);
    }

    #[test]
    fn fps_interval_values() {
        assert_eq!(fps_interval(0), 0);
        assert_eq!(fps_interval(60), 166_666);
        assert_eq!(fps_interval(240), 41_666);
    }

    #[test]
    fn cfr_pts_has_no_drift() {
        // El slot `fps` cae exactamente en el segundo, sin acumular error aunque 10⁷/fps no
        // sea entero: es la garantía del CFR por índice de slot.
        for fps in [20u32, 30, 60, 120, 144, 240] {
            assert_eq!(cfr_pts(fps as i64, fps), 10_000_000, "fps={fps}");
        }
        assert_eq!(cfr_pts(0, 60), 0);
        // Monotonía estricta.
        assert!(cfr_pts(2, 60) > cfr_pts(1, 60));
    }

    #[test]
    fn time_slot_snaps_to_nearest() {
        let iv = fps_interval(60); // 166_666
        // Frame en el instante base => slot 0.
        assert_eq!(time_slot(1_000, 1_000, iv), 0);
        // Antes del base (jitter) => nunca negativo.
        assert_eq!(time_slot(500, 1_000, iv), 0);
        // Redondeo al slot más cercano, no floor: 0.6 de slot cae en el 1.
        assert_eq!(time_slot(iv * 6 / 10, 0, iv), 1);
        assert_eq!(time_slot(iv * 4 / 10, 0, iv), 0);
        // Fuente a 60 exactos: cada frame en su slot, monótono y sin colisiones.
        for k in 0..120i64 {
            assert_eq!(time_slot(k * iv, 0, iv), k, "k={k}");
        }
        // Fuente a 30 en clip de 60: los frames caen en slots pares (0,2,4…) => el
        // duplicado de relleno los convierte en 60 sin batido.
        let iv30 = fps_interval(30);
        for k in 0..60i64 {
            assert_eq!(time_slot(k * iv30, 0, iv), k * 2, "k={k}");
        }
    }

    #[test]
    fn rebuild_resets_ring_and_keeps_it_bounded() {
        let fps = 60u32;
        let iv = fps_interval(fps);
        let gop = 60i64; // keyframe cada segundo
        let mut buf = ReplayBuffer::new(2, 1920, 1080, fps, 0); // ventana 2 s
        let cap = fps as usize * 4; // holgura sobre la ventana + 1 GOP

        // Segmento 1: 10 s de captura. La poda por tiempo debe acotarlo a ~la ventana.
        for i in 0..(fps as i64 * 10) {
            buf.push(vec![0u8; 1000], i * iv, iv, i % gop == 0);
        }
        assert!(buf.packets.len() <= cap, "seg1 sin acotar: {}", buf.packets.len());

        // Rebuild a otra ventana con la MISMA resolución: el PTS del nuevo pipeline reinicia a
        // ~0. begin_segment debe reiniciar el ring; si no, la poda (que asume timestamps
        // monótonos) deja de disparar y el ring crece sin límite (la fuga de RAM).
        buf.begin_segment(1920, 1080, fps, 0);

        // Segmento 2: otros 10 s desde t=0.
        for i in 0..(fps as i64 * 10) {
            buf.push(vec![0u8; 1000], i * iv, iv, i % gop == 0);
        }
        assert!(
            buf.packets.len() <= cap,
            "seg2 sin acotar (fuga): {}",
            buf.packets.len()
        );
    }

    #[test]
    fn small_window_size_changes_do_not_rebuild() {
        // Valorant sin bordes al perder y recuperar el foco.
        assert!(!size_changed_enough(1920, 1080, 1920, 1078));
        assert!(!size_changed_enough(1920, 1078, 1920, 1080));
        // Ventana con bordes a pantalla completa, o cambio de resolución.
        assert!(size_changed_enough(1904, 1041, 1920, 1080));
        assert!(size_changed_enough(1280, 720, 1920, 1080));
    }

    #[test]
    fn enc_buffer_frames_clamped() {
        assert_eq!(enc_buffer_frames(10), 6);
        assert_eq!(enc_buffer_frames(20), 6);
        assert_eq!(enc_buffer_frames(60), 18);
        assert_eq!(enc_buffer_frames(240), 24);
    }

    #[test]
    fn output_dims_never_upscales() {
        assert_eq!(output_dims(1920, 1080, 0), (1920, 1080));
        assert_eq!(output_dims(1920, 1080, 1080), (1920, 1080));
        assert_eq!(output_dims(1920, 1080, 2160), (1920, 1080));
        assert_eq!(output_dims(1920, 1080, 720), (1280, 720));
        // Redondeo a par manteniendo aspecto.
        assert_eq!(output_dims(1918, 1080, 721), (1278, 720));
    }

    #[test]
    fn bitrate_floor_and_order() {
        // Combo ligero: por debajo del piso de 1 Mbps.
        assert_eq!(target_bitrate(640, 360, 20, bitrate_factor("low")), 1_000_000);
        // Más resolución/fps/calidad => más bitrate (sin depender de la exactitud del f64).
        let high = bitrate_factor("high");
        assert!(target_bitrate(1920, 1080, 60, high) > target_bitrate(1280, 720, 60, high));
        assert!(target_bitrate(1920, 1080, 60, high) > target_bitrate(1920, 1080, 30, high));
        let ladder = ["low", "normal", "high", "veryhigh", "ultra"].map(|q| target_bitrate(1920, 1080, 60, bitrate_factor(q)));
        assert!(ladder.windows(2).all(|w| w[0] < w[1]), "{ladder:?}");
    }

    #[test]
    fn bitrate_grows_slower_above_60_fps_and_has_a_ceiling() {
        let high = bitrate_factor("high");
        let ultra = bitrate_factor("ultra");
        // 1080p60 Alto en ~20 Mbps: los niveles están calibrados ahí.
        let base = target_bitrate(1920, 1080, 60, high);
        assert!((19_500_000..=20_500_000).contains(&base), "{base}");
        // 240 FPS cuestan el doble que 60, no el cuádruple.
        let fast = target_bitrate(1920, 1080, 240, high);
        assert!((fast as f64 / base as f64 - 2.0).abs() < 0.01, "{fast}");
        // 4K60 Ultra (~200 Mbps sin techo) queda en el techo; 4K60 Alto (~80 Mbps) no.
        assert_eq!(target_bitrate(3840, 2160, 60, ultra), MAX_BITRATE);
        assert!(target_bitrate(3840, 2160, 60, high) < MAX_BITRATE);
    }

    #[test]
    fn peak_bitrate_is_1_75x() {
        assert_eq!(peak_bitrate(40_000_000), 70_000_000);
        assert_eq!(peak_bitrate(0), 0);
        assert_eq!(peak_bitrate(400_000_000), 300_000_000);
    }

    #[test]
    fn selector_keeps_one_frame_per_slot() {
        let sel = SlotSelector::new();
        let interval = 100;
        // Primer frame: abre el slot 0.
        assert!(sel.keep(1000, interval));
        // Dentro del mismo slot: se descarta (no dos frames en un slot).
        assert!(!sel.keep(1040, interval));
        // Slot 1 (centro 1100, redondeo al más cercano): se guarda.
        assert!(sel.keep(1100, interval));
        // Otro dentro del slot 1: se descarta.
        assert!(!sel.keep(1130, interval));
        // interval<=0 => sin límite.
        assert!(sel.keep(0, 0));
    }

    // Núcleo del arreglo del judder: dos frames casi contiguos (burst sub-slot que WGC entrega
    // al presentar dos veces) caen en el mismo slot => solo se conserva UNO. La reja anterior,
    // desfasada de la del pump, podía conservar ambos (par casi-duplicado = batido).
    #[test]
    fn selector_collapses_subslot_burst() {
        let sel = SlotSelector::new();
        let interval = 166_666; // 60 fps
        assert!(sel.keep(0, interval)); // slot 0
        assert!(!sel.keep(1_000, interval)); // +0.1 ms: mismo slot
        assert!(!sel.keep(2_000, interval)); // +0.2 ms: mismo slot
        assert!(sel.keep(interval, interval)); // slot 1
    }

    // Un juego a 110 fps muestreado a 60: ningún par de frames conservados cae en el mismo slot
    // (sin agrupamiento) y el recuento queda en ~60. Es el caso que se veía a tirones.
    #[test]
    fn selector_no_clustering_at_110fps() {
        let sel = SlotSelector::new();
        let interval = fps_interval(60);
        let src_period = 10_000_000f64 / 110.0;
        let mut base = None;
        let mut last_slot = i64::MIN;
        let mut kept = 0;
        for k in 0..110i64 {
            let t = (k as f64 * src_period) as i64;
            if sel.keep(t, interval) {
                kept += 1;
                let slot = time_slot(t, *base.get_or_insert(t), interval);
                // Estrictamente creciente: nunca dos frames en el mismo slot.
                assert!(slot > last_slot, "slot {slot} no supera a {last_slot}");
                last_slot = slot;
            }
        }
        assert!((59..=61).contains(&kept), "kept={kept} fuera de ~60");
    }

    // Hueco real (juego congelado/minimizado): al reanudar, el slot salta y se conserva el
    // frame; el pump absorbe el salto con su guarda STALL. No hay spam ni recuento inflado.
    #[test]
    fn selector_jumps_after_freeze() {
        let sel = SlotSelector::new();
        let interval = 100;
        assert!(sel.keep(0, interval)); // slot 0
        assert!(sel.keep(2_000, interval)); // hueco de 20 slots: se conserva el primero tras el hueco
        assert!(!sel.keep(2_030, interval)); // mismo slot que el anterior: se descarta
    }

    // El guardado ancla el clip al IDR anterior al inicio de la ventana (hasta ~1 GOP atrás).
    // El ring de audio debe conservar historia hasta ese keyframe; si no, el clip arranca con
    // vídeo pero sin audio (el hueco de "el primer medio segundo").
    #[test]
    fn audio_reaches_back_to_video_anchor_keyframe() {
        let fps = 20u32;
        let mut buf = ReplayBuffer::new(2, 1920, 1080, fps, 8_000_000); // ventana 2 s
        buf.init_audio(&[test_spec("mix", 2)]);

        let vframe = 10_000_000 / fps as i64; // 1/fps en unidades de 100 ns
        let gop = fps as i64; // keyframe cada ~1 s
        // 5,5 s de vídeo: fuerza la poda con el cutoff cayendo entre dos keyframes.
        let nframes = fps as i64 * 55 / 10;
        for i in 0..nframes {
            buf.push(vec![0u8; 16], i * vframe, vframe, i % gop == 0);
        }
        // Audio continuo (~21 ms por paquete AAC a 48 kHz) sobre el mismo lapso.
        let aframe = 1024 * 10_000_000 / 48_000;
        let mut t = 0i64;
        while t <= (nframes - 1) * vframe {
            buf.push_audio(0, vec![0u8; 8], t, aframe);
            t += aframe;
        }

        let anchor = buf.packets.iter().find(|p| p.key).map(|p| p.time).unwrap();
        let earliest_audio = buf.audio[0].packets.front().unwrap().time;
        assert!(
            earliest_audio <= anchor,
            "audio arranca en {earliest_audio} pero el clip se ancla al keyframe {anchor}: \
             hueco inicial sin audio",
        );
    }

    const TEST_SEQ: [u8; 16] = [0, 0, 0, 1, 0x67, 0x4D, 0x00, 0x1F, 0x95, 0xA8, 0, 0, 0, 1, 0x68, 0xEE];

    fn test_spec(id: &str, channels: u16) -> audio::TrackSpec {
        audio::TrackSpec { id: id.into(), name: id.into(), rate: 48_000, channels }
    }

    fn test_audio_header() -> Vec<u8> {
        let mut ud = vec![0u8; 12];
        ud.extend_from_slice(&[0x11, 0x90]);
        ud
    }

    // El muxer en directo no debe abrir el archivo hasta tener las cabeceras de vídeo Y de cada
    // pista de audio esperada. Con paquetes sintéticos solo se prueba el handshake; la validez
    // del MP4 la cubre livemux_writes_a_playable_file con bitstream real.
    #[test]
    fn livemux_waits_for_headers_before_writing() {
        ensure_mf();
        let path = std::env::temp_dir()
            .join("flashback_livemux_test1.mp4")
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_file(&path);
        let mux = LiveMux::new(path.clone(), 1920, 1080, vec![test_spec("mix", 2)]);

        mux.set_seq_header(TEST_SEQ.to_vec());
        mux.push_video(vec![0u8; 64], 0, 333_333, true);
        assert!(
            !mux.is_writing(),
            "no debe arrancar sin la cabecera de la pista de audio esperada"
        );

        mux.set_audio_header(0, test_audio_header(), 0);
        mux.push_audio(0, Arc::new(vec![0u8; 16]), 0, 213_333);
        assert!(mux.is_writing(), "con vídeo + cabecera de audio debe estar escribiendo");

        let _ = mux.finalize(); // no se asegura un MP4 válido con datos falsos
        let _ = std::fs::remove_file(&path);
    }

    // Si una pista de audio esperada nunca reporta cabecera, el timeout la descarta y el resto
    // arranca igual (un micrófono muerto no debe bloquear el archivo para siempre).
    #[test]
    fn livemux_timeout_drops_missing_audio_track() {
        ensure_mf();
        let path = std::env::temp_dir()
            .join("flashback_livemux_test2.mp4")
            .to_string_lossy()
            .into_owned();
        let _ = std::fs::remove_file(&path);
        let mux = LiveMux::new(path.clone(), 1920, 1080, vec![test_spec("mix", 2), test_spec("mic", 1)]);
        mux.set_header_timeout(Duration::from_millis(0));

        mux.set_seq_header(TEST_SEQ.to_vec());
        mux.set_audio_header(0, test_audio_header(), 0);
        mux.push_video(vec![0u8; 64], 0, 333_333, true);
        assert!(
            mux.is_writing(),
            "con timeout vencido debe arrancar descartando el micrófono"
        );
        // El micrófono sin cabecera quedó descartado: no debe existir su stream.
        assert!(mux.audio_track_is_none(1));

        let _ = mux.finalize();
        let _ = std::fs::remove_file(&path);
    }

    // Sin vídeo no hay base temporal: no se abre archivo y finalize devuelve None.
    #[test]
    fn livemux_no_video_returns_none() {
        ensure_mf();
        let mux =
            LiveMux::new("nonexistent.mp4".into(), 1920, 1080, vec![test_spec("mix", 2)]);
        assert_eq!(mux.finalize(), None);
    }

    #[test]
    fn livemux_writes_a_playable_file() {
        let m = crate::mp4mux::mf_tests::media(0);
        let path = std::env::temp_dir()
            .join(format!("flashback_livemux_real_{}.mp4", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let mux = LiveMux::new(path.clone(), 128, 72, vec![test_spec("mix", 2)]);
        mux.set_seq_header(m.seq.clone());
        mux.set_audio_header(0, test_audio_header(), 0);
        let mut audio = m.audio.iter().peekable();
        for (data, time, key) in &m.video {
            while let Some((a, at)) = audio.next_if(|(_, at)| at <= time) {
                mux.push_audio(0, Arc::new(a.clone()), *at, 213_333);
            }
            mux.push_video_bytes(Arc::new(data.clone()), *time, 333_333, *key);
        }
        assert_eq!(mux.finalize(), Some(path.clone()));
        let read = crate::mp4mux::mf_tests::read(std::path::Path::new(&path));
        let _ = std::fs::remove_file(&path);
        assert_eq!(read.video, 30);
        assert!(read.audio > 20);
    }

    #[test]
    fn out_of_focus_card_composes_from_an_nv12_frame() {
        ensure_mf();
        let (device, _) = create_device().unwrap();
        let ctx = unsafe { device.GetImmediateContext().unwrap() };
        let (w, h) = (1280, 720);
        let frame = scaler::create_nv12_targets(&device, w, h, 1).unwrap().remove(0);
        let card = build_card(&device, &ctx, (w, h), 60, true, "Fuera de foco").unwrap();
        card.compose(&frame).unwrap();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut st = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut st)).unwrap() };
        let st = st.unwrap();
        let (lo, hi) = unsafe {
            ctx.CopyResource(&st, card.frame());
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let mut range = (255u8, 0u8);
            for row in 0..h as usize {
                let line = std::slice::from_raw_parts((map.pData as *const u8).add(row * map.RowPitch as usize), w as usize);
                for &y in line {
                    range = (range.0.min(y), range.1.max(y));
                }
            }
            ctx.Unmap(&st, 0);
            range
        };
        assert!(hi - lo > 64, "cartel sin texto: Y entre {lo} y {hi}");
    }

    fn process_vram() -> u64 {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO};
        unsafe {
            let f: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            let a: IDXGIAdapter3 = f.EnumAdapters1(0).unwrap().cast().unwrap();
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).unwrap();
            info.CurrentUsage
        }
    }

    // Primer fotograma decodificado (plano Y), tamaño y nº de fotogramas del clip.
    fn decode(path: &str) -> (u32, u32, usize, Vec<u8>) {
        unsafe {
            ensure_mf();
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).unwrap();
            let out = MFCreateMediaType().unwrap();
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).unwrap();
            let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetCurrentMediaType(stream, None, &out).unwrap();
            let size = reader.GetCurrentMediaType(stream).unwrap().GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
            let (w, h) = ((size >> 32) as u32, size as u32);
            let mut frames = 0;
            let mut first = Vec::new();
            loop {
                let mut flags = 0u32;
                let mut sample = None;
                reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)).unwrap();
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else { continue };
                if frames == 0 {
                    let buf = sample.ConvertToContiguousBuffer().unwrap();
                    let mut ptr = std::ptr::null_mut();
                    let mut len = 0u32;
                    buf.Lock(&mut ptr, None, Some(&mut len)).unwrap();
                    first = std::slice::from_raw_parts(ptr, (w * h) as usize).to_vec();
                    buf.Unlock().unwrap();
                }
                frames += 1;
            }
            (w, h, frames, first)
        }
    }

    fn replay_run(resolution: u32, force_mft: bool) -> (u64, (u32, u32, usize, Vec<u8>)) {
        FORCE_MFT_CONVERTER.store(force_mft, Ordering::SeqCst);
        let monitor = list_monitors().into_iter().find(|m| m.primary).expect("sin monitor");
        let dir = std::env::temp_dir().join(format!("flashback_e2e_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let before = process_vram();
        start_replay(
            monitor.id, dir.to_string_lossy().into_owned(), 10, 60, "high".into(), resolution,
            false, String::new(), "Auto".into(), "wgc".into(), Box::new(|| {}), String::new(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_secs(4));
        let vram = process_vram().saturating_sub(before);
        let path = save_replay("test").expect("no se guardó el replay");
        stop_replay();
        let got = decode(&path);
        let _ = std::fs::remove_file(&path);
        (vram, got)
    }

    // Pipeline real (WGC + encoder por hardware) sobre el monitor principal, con el anillo NV12
    // directo y con el camino del conversor MFT: mismo tamaño y fotogramas, imagen no vacía y
    // menos VRAM. No compara píxeles entre pasadas porque la pantalla cambia; la igualdad de
    // color la fija scaler::tests.
    // cargo test --lib real_capture -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_capture_direct_nv12_matches_mft_path() {
        for resolution in [0, 720] {
            let (vram_mft, mft) = replay_run(resolution, true);
            let (vram_direct, direct) = replay_run(resolution, false);
            eprintln!(
                "resolución {resolution}: MFT {}x{} {} fotogramas, VRAM +{} MB | directo {}x{} {} fotogramas, VRAM +{} MB",
                mft.0, mft.1, mft.2, vram_mft >> 20, direct.0, direct.1, direct.2, vram_direct >> 20
            );
            assert_eq!((mft.0, mft.1), (direct.0, direct.1));
            assert!(direct.2 > 120, "pocos fotogramas: {}", direct.2);
            let (lo, hi) = direct.3.iter().fold((255u8, 0u8), |(lo, hi), &y| (lo.min(y), hi.max(y)));
            assert!(hi - lo > 64, "fotograma plano: Y entre {lo} y {hi}");
            assert!(vram_direct < vram_mft);
        }
    }

    #[test]
    #[ignore]
    fn real_dxgi_duplicates_one_monitor_frame() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let monitor = list_monitors().into_iter().find(|m| m.primary).expect("sin monitor");
        let target = prepare_dxgi(&monitor.id).expect("DXGI no abrió el monitor");
        let mut dup = dxgi::Duplicator::open(&target.device, target.output).expect("DuplicateOutput");
        let mut got = None;
        for _ in 0..30 {
            match dup.acquire(100) {
                Ok(Some(frame)) => {
                    got = Some((frame.width, frame.height));
                    dup.release();
                    break;
                }
                Ok(None) => {}
                Err(e) => panic!("AcquireNextFrame: {e:?}"),
            }
        }
        eprintln!("DXGI frame {:?}", got);
        assert!(got.is_some(), "DXGI no entregó ningún fotograma");
    }

    // Misma tubería con Desktop Duplication sobre el monitor principal.
    // cargo test --lib real_dxgi -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_dxgi_monitor_replay_records_frames() {
        let monitor = list_monitors().into_iter().find(|m| m.primary).expect("sin monitor");
        let dir = std::env::temp_dir().join(format!("flashback_dxgi_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        start_replay(
            monitor.id, dir.to_string_lossy().into_owned(), 10, 60, "high".into(), 720,
            false, String::new(), "Auto".into(), "dxgi".into(), Box::new(|| {}), String::new(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_secs(4));
        let path = save_replay("dxgi").expect("no se guardó el replay DXGI");
        stop_replay();
        let got = decode(&path);
        let _ = std::fs::remove_file(&path);
        eprintln!("DXGI {}x{} {} fotogramas", got.0, got.1, got.2);
        assert!(got.2 > 60, "pocos fotogramas: {}", got.2);
        let (lo, hi) = got.3.iter().fold((255u8, 0u8), |(lo, hi), &y| (lo.min(y), hi.max(y)));
        assert!(hi - lo > 32, "fotograma plano: Y entre {lo} y {hi}");
    }
}
