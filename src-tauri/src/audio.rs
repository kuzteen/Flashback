// Captura de audio WASAPI (loopback de sistema + micrófono), desacoplada de capture.rs
// (ver CLAUDE.md §4: módulos con límites claros). No se pasa ningún objeto COM entre
// hilos: cada hilo que lo necesita inicializa su propio apartamento y resuelve el
// dispositivo por su cuenta.


use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;


use windows::core::{Result, GUID, HSTRING, PCWSTR};
use windows::Devices::Enumeration::{DeviceClass, DeviceInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority,
    CreateEventW, WaitForSingleObject, AVRT_PRIORITY_HIGH,
};

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
// KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: no añadimos Win32_Media_Multimedia solo por este GUID.
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Clone)]
pub enum TrackKind {
    SystemLoopback,
    Microphone(String),
}

// Pista de audio que llevará el clip, en el orden en que se escribe. La primera es siempre la mezcla
// de todas las demás: es la que suena en cualquier reproductor, que solo reproduce una. Las demás son
// cada fuente por separado, para ajustarlas en el editor.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrackSpec {
    pub id: String,
    pub name: String,
    pub rate: u32,
    pub channels: u16,
}

enum Feed {
    Mix,
    Loopback(u16),
    Mic(String, u16),
    // Juego y apps: una pista por destino, desde `first`.
    Apps(usize, Vec<crate::appaudio::Target>),
}

pub struct AudioLayout {
    pub specs: Vec<TrackSpec>,
    feeds: Vec<(usize, Feed)>,
}

// Retraso de la mezcla sobre el reloj: el mayor de sus fuentes (el micro con supresión de ruido y las
// apps, que agrupan varios procesos) más margen, para no cerrar un bloque antes de que llegue todo.
// Si un paquete de app llega tarde se espera hasta MIX_MAX_LATENCY_HNS antes de rellenar silencio.
const MIX_LATENCY_HNS: i64 = 1_500_000;
const MIX_MAX_LATENCY_HNS: i64 = 3_500_000;

impl AudioLayout {
    // Qué pistas lleva el clip según el modo de audio y el micro. Se asume COM inicializado (MTA).
    pub fn plan(mic_device: Option<&str>) -> AudioLayout {
        let mut specs = Vec::new();
        let mut feeds = Vec::new();
        let spec = |id: &str, name: &str, channels: u16| TrackSpec {
            id: id.to_string(),
            name: name.to_string(),
            rate: crate::audiomix::RATE,
            channels,
        };
        match crate::appaudio::configured() {
            Some(apps) => {
                let mut slots = vec![crate::appaudio::Target::Game];
                let game = crate::detect::current_game().map(|g| g.name).unwrap_or_else(|| "Game".into());
                specs.push(spec("game", &game, 2));
                for app in apps {
                    slots.push(crate::appaudio::Target::Exe(app.exe.to_lowercase()));
                    specs.push(spec(&format!("app:{}", app.exe.to_lowercase()), &app.name, 2));
                }
                feeds.push((0, Feed::Apps(0, slots)));
            }
            None => {
                if let Some((_, ch)) = probe_format(&TrackKind::SystemLoopback) {
                    feeds.push((specs.len(), Feed::Loopback(ch)));
                    specs.push(spec("sys", "System", target_channels(ch)));
                }
            }
        }
        if let Some(device) = mic_device.filter(|d| !d.is_empty()) {
            match probe_format(&TrackKind::Microphone(device.to_string())) {
                Some((_, ch)) => {
                    feeds.push((specs.len(), Feed::Mic(device.to_string(), ch)));
                    specs.push(spec("mic", "Microphone", target_channels(ch)));
                }
                None => log::warn!("audio: no se pudo abrir el micrófono (device='{device}')"),
            }
        }
        if specs.is_empty() {
            return AudioLayout { specs, feeds };
        }
        specs.insert(0, spec("mix", "Mix", 2));
        for (first, feed) in &mut feeds {
            *first += 1;
            if let Feed::Apps(f, _) = feed {
                *f += 1;
            }
        }
        feeds.insert(0, (0, Feed::Mix));
        AudioLayout { specs, feeds }
    }

    // Arranca las pistas; `sink_for(i)` recibe el AAC de specs[i].
    pub fn spawn(&self, sink_for: impl Fn(usize) -> Arc<dyn AudioSink>, denoise: bool) -> Vec<TrackHandle> {
        let bus = Arc::new(crate::audiomix::MixBus::new(crate::audiomix::now_hns() - MIX_MAX_LATENCY_HNS));
        let mut handles = Vec::new();
        for (i, feed) in &self.feeds {
            let ch = self.specs[*i].channels;
            match feed {
                Feed::Mix => handles.push(spawn_mix(bus.clone(), sink_for(*i))),
                Feed::Loopback(native) => handles.push(spawn_track(
                    TrackKind::SystemLoopback,
                    Encoding::Aac(aac_bitrate(ch)),
                    *native,
                    sink_for(*i),
                    Some(Arc::new(BusTap { bus: bus.clone(), key: 1 << 40, channels: ch as usize })),
                    false,
                )),
                Feed::Mic(device, native) => handles.push(spawn_track(
                    TrackKind::Microphone(device.clone()),
                    Encoding::Aac(aac_bitrate(ch)),
                    *native,
                    sink_for(*i),
                    Some(Arc::new(BusTap { bus: bus.clone(), key: 2 << 40, channels: ch as usize })),
                    denoise,
                )),
                Feed::Apps(first, slots) => {
                    let sinks = (0..slots.len()).map(|k| sink_for(first + k)).collect();
                    handles.push(spawn_apps(slots.clone(), sinks, bus.clone()));
                }
            }
        }
        handles
    }
}

// Valor válido de bytes/seg del encoder AAC de Media Foundation (admite 12000, 16000,
// 20000 y 24000 = 96/128/160/192 kbps). Fuera de esa lista el encoder rechaza el tipo.
pub fn aac_bitrate(channels: u16) -> u32 {
    if channels <= 1 {
        96_000
    } else {
        128_000
    }
}

struct BusTap {
    bus: Arc<crate::audiomix::MixBus>,
    key: u64,
    channels: usize,
}

impl PcmTap for BusTap {
    fn on_pcm(&self, pcm: &[u8], time: i64, _dur: i64) {
        let samples: Vec<i16> = pcm.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        self.bus.push(self.key, time, &samples, self.channels);
    }
}

fn spawn_worker(name: &str, body: impl FnOnce(&Arc<AtomicBool>) + Send + 'static) -> TrackHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = stop.clone();
    let handle = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let _mmcss = mmcss_register("Pro Audio");
            body(&stop_t);
            unsafe { CoUninitialize() };
        })
        .expect("no se pudo crear el hilo de audio");
    TrackHandle { stop, handle: Some(handle) }
}

// Pista de mezcla: cada 10 ms cierra lo que ya llegó de todas las fuentes y lo codifica.
fn spawn_mix(bus: Arc<crate::audiomix::MixBus>, sink: Arc<dyn AudioSink>) -> TrackHandle {
    spawn_worker("flashback-audio-mix", move |stop| {
        let rate = crate::audiomix::RATE;
        let ch = crate::audiomix::CHANNELS;
        let mut aac = match build_aac_encoder(rate, ch, aac_bitrate(ch)) {
            Ok(mut enc) => {
                announce_header(&mut enc, &sink);
                Some(enc)
            }
            Err(e) => {
                log::warn!("la pista de mezcla no pudo crear su encoder AAC: {e:?}");
                return;
            }
        };
        let mut last_mix_log = std::time::Instant::now();
        let mut last_drop = 0i64;
        let mut last_zero = 0i64;
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            bus.drain_live(
                crate::audiomix::now_hns(),
                MIX_LATENCY_HNS,
                MIX_MAX_LATENCY_HNS,
                &mut |pcm, time, dur| emit_encoded(&mut aac, pcm, time, dur, &sink),
            );
            if last_mix_log.elapsed() >= std::time::Duration::from_secs(5) {
                let dropped = bus.discarded_frames();
                let zeros = bus.zero_filled_frames();
                if dropped > last_drop {
                    log::info!(
                        "audio: mezcla descartó {} frames tardíos, rellenó {} frames de silencio",
                        dropped - last_drop,
                        zeros - last_zero
                    );
                }
                last_drop = dropped;
                last_zero = zeros;
                last_mix_log = std::time::Instant::now();
            }
        }
    })
}

// Juego y apps en un solo hilo: cada destino con su encoder AAC y su pista.
fn spawn_apps(
    slots: Vec<crate::appaudio::Target>,
    sinks: Vec<Arc<dyn AudioSink>>,
    bus: Arc<crate::audiomix::MixBus>,
) -> TrackHandle {
    spawn_worker("flashback-audio-apps", move |stop| {
        let rate = crate::audiomix::RATE;
        let ch = crate::audiomix::CHANNELS;
        let mut encoders = Vec::new();
        for sink in &sinks {
            match build_aac_encoder(rate, ch, aac_bitrate(ch)) {
                Ok(mut enc) => {
                    announce_header(&mut enc, sink);
                    encoders.push(Some(enc));
                }
                Err(e) => {
                    log::warn!("audio de apps: el encoder AAC rechazó el formato: {e:?}");
                    return;
                }
            }
        }
        let mut emit: Vec<crate::audiomix::Emit> = encoders
            .iter_mut()
            .zip(&sinks)
            .map(|(enc, sink)| Box::new(move |pcm, time, dur| emit_encoded(enc, pcm, time, dur, sink)) as crate::audiomix::Emit)
            .collect();
        crate::appaudio::run(stop, &slots, &mut emit, Some(&bus));
    })
}

#[derive(Clone, Copy)]
pub enum Encoding {
    Aac(u32),
    Pcm,
}

// Toma del PCM ya downmezclado (post-downmix, antes de codificar) de una pista, para
// alimentar la pista de mezcla del clip. Se entrega el mismo `time` (QPC) que llevan los
// paquetes codificados, así la mezcla alinea por reloj absoluto compartido entre fuentes.
pub trait PcmTap: Send + Sync + 'static {
    fn on_pcm(&self, pcm: &[u8], time: i64, dur: i64);
}

pub trait AudioSink: Send + Sync + 'static {
    fn push(&self, data: Vec<u8>, time: i64, dur: i64);
    // Mejor esfuerzo: AudioSpecificConfig del AAC, para reconstruir el tipo de salida
    // al muxear desde el ring buffer. Solo lo usa el camino Aac.
    fn set_user_data(&self, _data: Vec<u8>) {}
    // MF_MT_AAC_PAYLOAD_TYPE real del encoder (0 = AAC crudo, sin framing ADTS/LOAS):
    // el muxer de Instant Replay debe declarar el mismo valor o el contenedor queda
    // con una configuración que el decodificador rechaza al reproducir.
    fn set_payload_type(&self, _v: u32) {}
}

pub struct TrackHandle {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TrackHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrackHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn device_active(device: &IMMDevice) -> bool {
    unsafe { device.GetState() }.map(|s| s == DEVICE_STATE_ACTIVE).unwrap_or(false)
}

fn selected_mic(enumerator: &IMMDeviceEnumerator, id: &str) -> Option<IMMDevice> {
    let endpoint = mmdevice_id_from_winrt(id);
    let id = HSTRING::from(endpoint.as_str());
    let device = unsafe { enumerator.GetDevice(&id) }.ok()?;
    device_active(&device).then_some(device)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CaptureInput {
    winrt_id: String,
    mm_id: String,
    name: String,
    active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MicChoice<'a> {
    Selected(&'a CaptureInput),
    SameName(&'a CaptureInput),
    Default,
}

// Un mezclador virtual (Sonar y similares) puede dejar el endpoint viejo en la lista y crear
// otro con el mismo nombre y un GUID nuevo. El ID guardado deja de servir; el nombre sí.
fn choose_mic<'a>(saved_id: &str, saved_name: Option<&str>, inputs: &'a [CaptureInput]) -> MicChoice<'a> {
    let saved_mm = mmdevice_id_from_winrt(saved_id);
    if let Some(input) = inputs.iter().find(|d| d.active && (d.winrt_id == saved_id || d.mm_id == saved_mm)) {
        return MicChoice::Selected(input);
    }
    let name = saved_name.filter(|n| !n.is_empty()).or_else(|| {
        inputs
            .iter()
            .find(|d| d.winrt_id == saved_id || d.mm_id == saved_mm)
            .map(|d| d.name.as_str())
    });
    if let Some(name) = name {
        if let Some(input) = inputs.iter().find(|d| d.active && d.name.eq_ignore_ascii_case(name)) {
            return MicChoice::SameName(input);
        }
    }
    MicChoice::Default
}

fn list_capture_inputs(enumerator: &IMMDeviceEnumerator) -> Vec<CaptureInput> {
    let Ok(collection) = DeviceInformation::FindAllAsyncDeviceClass(DeviceClass::AudioCapture).and_then(|op| op.get()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for device in &collection {
        let Ok(winrt_id) = device.Id() else { continue };
        let Ok(name) = device.Name() else { continue };
        let winrt_id = winrt_id.to_string();
        let mm_id = mmdevice_id_from_winrt(&winrt_id);
        let active = selected_mic(enumerator, &mm_id).is_some();
        out.push(CaptureInput { winrt_id, mm_id, name: name.to_string(), active });
    }
    out
}

fn device_from_mm_id(enumerator: &IMMDeviceEnumerator, mm_id: &str) -> Result<IMMDevice> {
    let id = HSTRING::from(mm_id);
    unsafe { enumerator.GetDevice(&id) }
}

static LAST_MIC_NAME: Mutex<Option<String>> = Mutex::new(None);

fn remember_mic_name(name: &str) {
    if name.is_empty() {
        return;
    }
    *LAST_MIC_NAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_string());
}

fn remembered_mic_name() -> Option<String> {
    LAST_MIC_NAME.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn resolve_mic(enumerator: &IMMDeviceEnumerator, id: &str) -> Result<IMMDevice> {
    static FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
    if let Some(device) = selected_mic(enumerator, id) {
        FALLBACK_LOGGED.store(false, Ordering::SeqCst);
        let inputs = list_capture_inputs(enumerator);
        let mm = mmdevice_id_from_winrt(id);
        if let Some(input) = inputs.iter().find(|d| d.winrt_id == id || d.mm_id == mm) {
            remember_mic_name(&input.name);
        }
        return Ok(device);
    }
    let inputs = list_capture_inputs(enumerator);
    let cached = remembered_mic_name();
    match choose_mic(id, cached.as_deref(), &inputs) {
        MicChoice::Selected(input) => {
            remember_mic_name(&input.name);
            device_from_mm_id(enumerator, &input.mm_id)
        }
        MicChoice::SameName(input) => {
            if !FALLBACK_LOGGED.swap(true, Ordering::SeqCst) {
                log::warn!(
                    "micrófono: '{id}' ya no está activo; se reabre '{}' ({})",
                    input.name,
                    input.mm_id
                );
            }
            remember_mic_name(&input.name);
            device_from_mm_id(enumerator, &input.mm_id)
        }
        MicChoice::Default => {
            if !FALLBACK_LOGGED.swap(true, Ordering::SeqCst) {
                log::warn!("micrófono: '{id}' no está activo; se usa la entrada por defecto");
            }
            default_endpoint(enumerator, true)
        }
    }
}

fn default_endpoint(enumerator: &IMMDeviceEnumerator, capture: bool) -> Result<IMMDevice> {
    if capture {
        unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
    } else {
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
    }
}

fn resolve_device(kind: &TrackKind) -> Result<IMMDevice> {
    let enumerator = enumerator()?;
    let device = match kind {
        TrackKind::SystemLoopback => default_endpoint(&enumerator, false),
        TrackKind::Microphone(id) => resolve_mic(&enumerator, id),
    }?;
    if let Ok(did) = unsafe { device.GetId() } {
        let did = unsafe { did.to_string() }.unwrap_or_default();
        let (label, idx) = match kind {
            TrackKind::SystemLoopback => ("sistema", 0usize),
            TrackKind::Microphone(_) => ("micrófono", 1usize),
        };
        // El pipeline resuelve el dispositivo en cada rebuild (retarget de ventana, device-lost);
        // solo se loguea cuando el endpoint cambia de verdad, para no inundar stderr con el mismo ID.
        static LAST: Mutex<[Option<String>; 2]> = Mutex::new([None, None]);
        let mut last = LAST.lock().unwrap();
        if last[idx].as_deref() != Some(did.as_str()) {
            last[idx] = Some(did.clone());
            log::info!("dispositivo de {label}: {did}");
        }
    }
    Ok(device)
}

// La lista de micrófonos se obtiene por WinRT (DeviceInformation), cuyos IDs tienen forma
// "\\?\SWD#MMDEVAPI#{0.0.1.00000000}.{guid}#{iface}". IMMDeviceEnumerator::GetDevice espera
// el ID de endpoint de MMDevice ("{0.0.1.00000000}.{guid}"), así que extraemos esa parte; si
// el patrón no aparece, se usa el ID tal cual (ya sería un ID de MMDevice).
fn mmdevice_id_from_winrt(id: &str) -> String {
    const MARK: &str = "MMDEVAPI#";
    if let Some(pos) = id.find(MARK) {
        let rest = &id[pos + MARK.len()..];
        return rest.split('#').next().unwrap_or(rest).to_string();
    }
    id.to_string()
}

// Sample rate/canales nativos del dispositivo, sin abrir un stream real. Llamarlo antes
// de construir el SinkWriter/buffer para declarar el stream de audio con el tipo
// correcto. Se asume que el hilo llamante ya tiene COM inicializado (MTA).
pub fn probe_format(kind: &TrackKind) -> Option<(u32, u16)> {
    let device = resolve_device(kind).ok()?;
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None).ok()? };
    let pwfx = unsafe { client.GetMixFormat().ok()? };
    let (rate, channels) = unsafe { ((*pwfx).nSamplesPerSec, (*pwfx).nChannels) };
    unsafe { CoTaskMemFree(Some(pwfx as *const _)) };
    Some((rate, channels))
}

// MMCSS para el hilo de audio: lo saca de la prioridad normal (starvable) y lo pone bajo el
// Multimedia Class Scheduler Service, que le garantiza CPU frente a un juego a pantalla
// completa. Mismo patrón que capture.rs (guard RAII que revierte al soltar). Duplicado a
// propósito para no acoplar el módulo de audio con el de captura (CLAUDE.md §4).
struct MmcssGuard(HANDLE);

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

fn mmcss_register(task: &str) -> Option<MmcssGuard> {
    let name = HSTRING::from(task);
    let mut idx = 0u32;
    match unsafe { AvSetMmThreadCharacteristicsW(PCWSTR(name.as_ptr()), &mut idx) } {
        Ok(h) if !h.is_invalid() => {
            let _ = unsafe { AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH) };
            Some(MmcssGuard(h))
        }
        Ok(_) => None,
        Err(e) => {
            log::warn!("mmcss: no se pudo registrar el hilo de audio en '{task}': {e:?}");
            None
        }
    }
}

pub fn spawn_track(
    kind: TrackKind,
    encoding: Encoding,
    channels: u16,
    sink: Arc<dyn AudioSink>,
    pcm_tap: Option<Arc<dyn PcmTap>>,
    denoise: bool,
) -> TrackHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_t = stop.clone();
    let handle = std::thread::Builder::new()
        .name("flashback-audio".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            // MMCSS: el hilo de audio sostiene el lock del ring buffer al empujar paquetes; si
            // un juego a pantalla completa lo deja sin CPU, el pump de vídeo (alta prioridad) se
            // bloquea esperando ese lock (inversión de prioridad). Registrarlo en "Pro Audio" le
            // garantiza scheduling y evita arrastrar al pump. Best-effort (ver capture.rs).
            let _mmcss = mmcss_register("Pro Audio");
            // run_track reabre el dispositivo si se pierde; solo vuelve cuando se pide parar
            // o si el encoder AAC no se puede crear. Un panic o ese fallo no deben dejar el
            // micro mudo el resto de la sesión: se reintenta mientras la captura siga viva.
            while !stop_t.load(Ordering::SeqCst) {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_track(&kind, encoding, channels, &sink, pcm_tap.as_ref(), denoise, &stop_t)
                }));
                match run {
                    Ok(Ok(())) => break,
                    Ok(Err(e)) => log::warn!("la pista de captura terminó con error: {e:?}"),
                    Err(_) => log::error!("la pista de captura terminó por panic; se reintenta"),
                }
                if stop_t.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            unsafe { CoUninitialize() };
        })
        .expect("no se pudo crear el hilo de audio");

    TrackHandle {
        stop,
        handle: Some(handle),
    }
}

// Stream WASAPI abierto sobre un dispositivo concreto. Si el formato nativo tiene la frecuencia
// de la pista se lee tal cual (float o PCM16, con downmix propio); si no, se pide a Windows PCM16
// ya remuestreado y con los canales de la pista (AUTOCONVERTPCM), así un DAC a 96/192 kHz o un
// micro de 16 kHz entran igual que uno de 48 kHz.
struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: HANDLE,
    channels: u16,
    block_align: u16,
    bits: u16,
    is_float: bool,
    device_id: String,
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            let _ = CloseHandle(self.event);
        }
    }
}

fn device_id(device: &IMMDevice) -> String {
    unsafe { device.GetId().ok().and_then(|id| id.to_string().ok()) }.unwrap_or_default()
}

fn open_stream(kind: &TrackKind, rate: u32, channels: u16) -> Result<Stream> {
    let device = resolve_device(kind)?;
    let id = device_id(&device);
    if !device_active(&device) {
        return Err(windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
    }
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
    let pwfx = unsafe { client.GetMixFormat()? };
    let (mix_rate, mix_ch, mix_align, mix_bits, mix_float) = unsafe {
        ((*pwfx).nSamplesPerSec, (*pwfx).nChannels, (*pwfx).nBlockAlign, (*pwfx).wBitsPerSample, is_float_format(pwfx))
    };

    let mut flags: u32 = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    if matches!(kind, TrackKind::SystemLoopback) {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    let native = mix_rate == rate && (mix_float || mix_bits == 16);
    // Buffer de 2s: generoso para no perder paquetes si el hilo se retrasa un momento;
    // el ritmo real lo marca el evento, no este tamaño.
    let (init, fmt) = if native {
        let r = unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 20_000_000, 0, pwfx, None) };
        (r, (mix_ch, mix_align, mix_bits, mix_float))
    } else {
        let align = channels * 2;
        let wanted = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * align as u32,
            nBlockAlign: align,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let conv = flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let r = unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, conv, 20_000_000, 0, &wanted, None) };
        (r, (channels, align, 16, false))
    };
    unsafe { CoTaskMemFree(Some(pwfx as *const _)) };
    init?;

    let event = unsafe { CreateEventW(None, false, false, PCWSTR::null())? };
    let stream = (|| -> Result<Stream> {
        unsafe { client.SetEventHandle(event)? };
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        unsafe { client.Start()? };
        Ok(Stream {
            client: client.clone(),
            capture,
            event,
            channels: fmt.0,
            block_align: fmt.1,
            bits: fmt.2,
            is_float: fmt.3,
            device_id: id,
        })
    })();
    if stream.is_err() {
        unsafe { let _ = CloseHandle(event); }
    }
    stream
}

enum StreamEnd {
    Stopped,
    // El dispositivo desapareció, se invalidó, se quedó mudo o dejó de ser el que toca: hay que reabrir.
    Lost(&'static str),
}

fn track_label(kind: &TrackKind) -> &'static str {
    match kind {
        TrackKind::SystemLoopback => "sistema",
        TrackKind::Microphone(_) => "micrófono",
    }
}

fn wasapi_err(op: &str, err: &windows::core::Error) {
    log::warn!("audio: {op} falló: {err:?} (0x{:08X})", err.code().0 as u32);
}

// El micro en captura compartida entrega paquetes cada ~10 ms. Si deja de hacerlo sin error
// WASAPI, el cliente suele haber quedado inválido tras suspensión, reenumeración USB o un
// mezclador virtual, y el bucle seguiría rellenando silencio. El loopback sí puede callar
// cuando no suena nada, así que el vigilante es solo del micrófono.
const MIC_STALL: std::time::Duration = std::time::Duration::from_secs(2);
const HEALTH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
const HEARTBEAT_EVERY: std::time::Duration = std::time::Duration::from_secs(600);
// Holgura frente al QPC: un paquete más viejo o más nuevo que esto no es deriva normal.
const TIMESTAMP_SLACK_HNS: i64 = 20_000_000;

fn mic_stalled(kind: &TrackKind, idle: std::time::Duration) -> bool {
    matches!(kind, TrackKind::Microphone(_)) && idle >= MIC_STALL
}

fn packet_timestamp(qpc: u64, flags: u32, now: i64) -> (i64, bool) {
    let t = qpc as i64;
    let bad = flags & (AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32) != 0
        || qpc == 0
        || (now - t).abs() > TIMESTAMP_SLACK_HNS;
    if bad {
        (now, true)
    } else {
        (t, false)
    }
}

fn mic_health(kind: &TrackKind, opened_id: &str) -> Option<&'static str> {
    match resolve_device(kind) {
        Ok(device) => {
            let id = device_id(&device);
            if id.is_empty() {
                Some("sin entrada de captura")
            } else if id != opened_id {
                Some("el micrófono hay que reabrir en otro endpoint")
            } else if !device_active(&device) {
                Some("endpoint inactivo")
            } else {
                None
            }
        }
        Err(_) => Some("sin entrada de captura"),
    }
}

// La pista vive lo que dure la captura aunque el dispositivo cambie por debajo: al conectar unos
// cascos, cambiar la salida por defecto o desenchufar el micro se reabre contra el dispositivo
// que toque, sin reiniciar la captura. El encoder AAC y el formato de la pista son fijos, así que
// el clip sigue siendo una sola pista continua; solo queda el hueco del cambio.
#[allow(clippy::too_many_arguments)]
fn run_track(
    kind: &TrackKind,
    encoding: Encoding,
    channels: u16,
    sink: &Arc<dyn AudioSink>,
    pcm_tap: Option<&Arc<dyn PcmTap>>,
    denoise: bool,
    stop: &Arc<AtomicBool>,
) -> Result<()> {
    let (rate, dst_ch) = track_format(channels);
    let mut aac = match encoding {
        Encoding::Aac(bitrate) => match build_aac_encoder(rate, dst_ch, bitrate) {
            Ok(mut enc) => {
                announce_header(&mut enc, sink);
                Some(enc)
            }
            Err(e) => {
                log::warn!("el encoder AAC rechazó el formato (rate={rate} ch={dst_ch} bitrate={bitrate}): {e:?}");
                return Err(e);
            }
        },
        Encoding::Pcm => None,
    };
    // Las pistas del clip se colocan en el reloj del vídeo (QPC), no contando muestras: el reloj de
    // una interfaz de audio se desvía cientos de ppm del QPC (320 ppm medidos en una AudioBox, unos
    // 19 ms por minuto) y la pista acababa desfasada del vídeo y de la mezcla, que sí siguen al QPC.
    let mut clock = aac.as_ref().map(|_| Clock {
        mix: crate::audiomix::Mix::with_channels(crate::audiomix::now_hns() - CLOCK_MAX_LATENCY_HNS, dst_ch as usize),
        cursor: crate::audiomix::Cursor::default(),
    });

    let mut open_err_logged = false;
    while !stop.load(Ordering::SeqCst) {
        match open_stream(kind, rate, dst_ch) {
            Ok(stream) => {
                open_err_logged = false;
                // Uno nuevo por stream: tras reabrir el dispositivo no debe arrastrar audio del anterior.
                let mut denoiser = (denoise && rate == crate::denoise::RATE).then(|| crate::denoise::Denoiser::new(dst_ch));
                if let Some(c) = clock.as_mut() {
                    c.cursor = crate::audiomix::Cursor::default();
                }
                log::info!(
                    "audio: stream abierto ({}, device={}, {} Hz, {} ch)",
                    track_label(kind),
                    stream.device_id,
                    rate,
                    dst_ch
                );
                match pump_stream(&stream, kind, rate, dst_ch, &mut aac, &mut clock, &mut denoiser, sink, pcm_tap, stop) {
                    StreamEnd::Stopped => break,
                    StreamEnd::Lost(why) => {
                        log::warn!("audio: {} perdido ({why}); reabriendo la pista", track_label(kind))
                    }
                }
            }
            Err(e) => {
                if !open_err_logged {
                    log::warn!("no se pudo abrir el dispositivo; se reintenta cada segundo: {e:?}");
                    open_err_logged = true;
                }
            }
        }
        for _ in 0..10 {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn pump_stream(
    stream: &Stream,
    kind: &TrackKind,
    sample_rate: u32,
    dst_ch: u16,
    aac: &mut Option<AacEncoder>,
    clock: &mut Option<Clock>,
    denoiser: &mut Option<crate::denoise::Denoiser>,
    sink: &Arc<dyn AudioSink>,
    pcm_tap: Option<&Arc<dyn PcmTap>>,
    stop: &Arc<AtomicBool>,
) -> StreamEnd {
    let enumerator = enumerator().ok();
    let mut last_check = std::time::Instant::now();
    let mut last_packet = std::time::Instant::now();
    let mut last_heartbeat = std::time::Instant::now();
    let mut packets = 0u64;
    let mut repaired_stamps = 0u64;
    let mut stamp_repair_logged = false;

    while !stop.load(Ordering::SeqCst) {
        // El evento despierta de inmediato en captura normal (micrófono). En el loopback de
        // sistema el evento puede no señalizarse, así que NO condicionamos el drenaje a
        // WAIT_OBJECT_0: el timeout actúa como sondeo y, en ambos casos, vaciamos los
        // paquetes disponibles.
        unsafe { WaitForSingleObject(stream.event, 100); }

        if last_check.elapsed() >= HEALTH_EVERY {
            last_check = std::time::Instant::now();
            if let Err(e) = unsafe { stream.client.GetCurrentPadding() } {
                wasapi_err("GetCurrentPadding", &e);
                return StreamEnd::Lost("cliente invalidado");
            }
            match kind {
                TrackKind::SystemLoopback => {
                    if let Some(en) = &enumerator {
                        let current = default_endpoint(en, false).map(|d| device_id(&d)).unwrap_or_default();
                        if !current.is_empty() && current != stream.device_id {
                            return StreamEnd::Lost("cambió la salida por defecto");
                        }
                    }
                }
                TrackKind::Microphone(_) => {
                    if let Some(why) = mic_health(kind, &stream.device_id) {
                        return StreamEnd::Lost(why);
                    }
                }
            }
        }

        if mic_stalled(kind, last_packet.elapsed()) {
            log::warn!(
                "audio: micrófono sin paquetes durante {} ms (device={}); se reabre",
                last_packet.elapsed().as_millis(),
                stream.device_id
            );
            return StreamEnd::Lost("captura detenida");
        }

        if matches!(kind, TrackKind::Microphone(_)) && last_heartbeat.elapsed() >= HEARTBEAT_EVERY {
            last_heartbeat = std::time::Instant::now();
            log::info!(
                "audio: micrófono vivo, {packets} paquetes, último hace {} ms, device={}",
                last_packet.elapsed().as_millis(),
                stream.device_id
            );
        }

        loop {
            let packet = match unsafe { stream.capture.GetNextPacketSize() } {
                Ok(n) => n,
                Err(e) => {
                    wasapi_err("GetNextPacketSize", &e);
                    return StreamEnd::Lost("error de lectura");
                }
            };
            if packet == 0 {
                break;
            }
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut buf_flags = 0u32;
            let mut qpc = 0u64;
            if let Err(e) = unsafe { stream.capture.GetBuffer(&mut data_ptr, &mut frames, &mut buf_flags, None, Some(&mut qpc)) } {
                wasapi_err("GetBuffer", &e);
                return StreamEnd::Lost("error de lectura");
            }
            let silent = buf_flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            let byte_len = frames as usize * stream.block_align as usize;
            let pcm16 = if silent {
                vec![0u8; frames as usize * stream.channels as usize * 2]
            } else if data_ptr.is_null() {
                Vec::new()
            } else {
                let raw = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                if stream.is_float {
                    float_to_pcm16(raw)
                } else if stream.bits == 16 {
                    raw.to_vec()
                } else {
                    Vec::new()
                }
            };
            if let Err(e) = unsafe { stream.capture.ReleaseBuffer(frames) } {
                wasapi_err("ReleaseBuffer", &e);
                return StreamEnd::Lost("error de lectura");
            }

            if frames > 0 {
                last_packet = std::time::Instant::now();
                packets += 1;
            }

            if !pcm16.is_empty() && frames > 0 {
                let mut out = downmix(pcm16, stream.channels as usize, dst_ch as usize);
                let dur = (frames as i64 * 10_000_000) / sample_rate.max(1) as i64;
                let now = crate::audiomix::now_hns();
                let (mut time, repaired) = packet_timestamp(qpc, buf_flags, now);
                if repaired {
                    repaired_stamps += 1;
                    if !stamp_repair_logged {
                        stamp_repair_logged = true;
                        log::warn!(
                            "audio: timestamp WASAPI inválido (qpc={qpc}, flags=0x{buf_flags:X}); se usa el reloj QPC"
                        );
                    }
                }
                if let Some(d) = denoiser {
                    d.process_live(&mut out);
                    time -= crate::denoise::DELAY_100NS;
                }
                if let Some(tap) = pcm_tap {
                    tap.on_pcm(&out, time, dur);
                }
                match clock.as_mut() {
                    Some(c) => {
                        let samples: Vec<i16> = out.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                        let stamp = c.mix.frame_at(time);
                        c.cursor.place(&mut c.mix, stamp, &samples);
                    }
                    None => emit_encoded(aac, out, time, dur, sink),
                }
            }
        }
        if let Some(c) = clock.as_mut() {
            let now = crate::audiomix::now_hns();
            let now_f = c.mix.frame_at(now);
            let min_lat = CLOCK_LATENCY_HNS * crate::audiomix::RATE as i64 / 10_000_000;
            let max_lat = CLOCK_MAX_LATENCY_HNS * crate::audiomix::RATE as i64 / 10_000_000;
            let upto = c.mix.live_upto(now_f, min_lat, max_lat);
            c.mix.drain(upto, &mut |pcm, time, dur| emit_encoded(aac, pcm, time, dur, sink));
        }
    }
    if repaired_stamps > 0 {
        log::info!("audio: {} timestamps WASAPI corregidos en este stream", repaired_stamps);
    }
    StreamEnd::Stopped
}

struct Clock {
    mix: crate::audiomix::Mix,
    cursor: crate::audiomix::Cursor,
}

// Margen para cerrar un bloque de la pista: el loopback puede tardar hasta 100 ms en despertar.
const CLOCK_LATENCY_HNS: i64 = 1_200_000;
const CLOCK_MAX_LATENCY_HNS: i64 = 3_000_000;

// Codifica (AAC) o reenvía (PCM) un bloque ya downmezclado al sink. Compartido por las
// pistas de captura y por el mezclador, que produce PCM y termina por el mismo camino.
fn emit_encoded(
    aac: &mut Option<AacEncoder>,
    pcm: Vec<u8>,
    time: i64,
    dur: i64,
    sink: &Arc<dyn AudioSink>,
) {
    match aac {
        Some(enc) => encode_aac(enc, &pcm, time, dur, sink),
        None => sink.push(pcm, time, dur),
    }
}

unsafe fn is_float_format(pwfx: *mut WAVEFORMATEX) -> bool {
    let tag = (*pwfx).wFormatTag;
    if tag == WAVE_FORMAT_IEEE_FLOAT_TAG {
        return true;
    }
    if tag == WAVE_FORMAT_EXTENSIBLE_TAG {
        let ext = pwfx as *const WAVEFORMATEXTENSIBLE;
        let sub = (*ext).SubFormat;
        return sub == SUBTYPE_IEEE_FLOAT;
    }
    false
}

fn float_to_pcm16(raw: &[u8]) -> Vec<u8> {
    let samples = raw.len() / 4;
    let mut out = Vec::with_capacity(samples * 2);
    for i in 0..samples {
        let f = f32::from_le_bytes([raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]]);
        let v = (f.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn target_channels(channels: u16) -> u16 {
    if channels <= 1 {
        1
    } else {
        2
    }
}

// El encoder AAC de Media Foundation solo admite 1-2 canales. Todas las pistas van a 48 kHz
// (Windows remuestrea al abrir, ver open_stream): la mezcla del clip suma muestras sin remuestrear,
// y la supresión de ruido del micro solo admite esa frecuencia.
pub fn track_format(channels: u16) -> (u32, u16) {
    (48000, target_channels(channels))
}

// Downmix de PCM16 entrelazado de `src` canales a `dst` (1 o 2). Para >2 canales aplica la
// matriz estándar (frontales íntegros, central y surround a 0.707) y satura a i16; LFE
// (índice 3) se descarta. Si src==dst no transforma. Mantiene el audio inteligible cuando
// la salida del sistema es 5.1/7.1, que el encoder AAC no aceptaría.
fn downmix(pcm: Vec<u8>, src: usize, dst: usize) -> Vec<u8> {
    if src == dst || src == 0 {
        return pcm;
    }
    let frames = pcm.len() / (src * 2);
    let rd = |i: usize| i16::from_le_bytes([pcm[i * 2], pcm[i * 2 + 1]]) as f32;

    if dst == 1 {
        let mut out = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let base = f * src;
            let mut acc = 0.0f32;
            for c in 0..src {
                acc += rd(base + c);
            }
            let v = (acc / src as f32).clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        return out;
    }

    let mut out = Vec::with_capacity(frames * 4);
    for f in 0..frames {
        let base = f * src;
        let mut l = rd(base);
        let mut r = rd(base + 1);
        if src >= 3 {
            let c = 0.707 * rd(base + 2);
            l += c;
            r += c;
        }
        let mut i = 4;
        while i < src {
            let s = 0.707 * rd(base + i);
            if (i - 4) % 2 == 0 {
                l += s;
            } else {
                r += s;
            }
            i += 1;
        }
        let li = l.clamp(-32768.0, 32767.0) as i16;
        let ri = r.clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&li.to_le_bytes());
        out.extend_from_slice(&ri.to_le_bytes());
    }
    out
}

// ===================== Encoder AAC crudo (camino Instant Replay) =====================
//
// A diferencia de la grabación manual (donde el SinkWriter resuelve su propio MFT AAC a
// partir del tipo declarado, igual que ya hace con el H.264), aquí necesitamos los
// paquetes ya codificados para el ring buffer: por eso se maneja el IMFTransform a mano,
// con el mismo idioma ProcessInput/ProcessOutput que ya usa el encoder de vídeo software.

struct AacEncoder {
    mft: IMFTransform,
    provides_output: bool,
    out_size: u32,
    user_data_sent: bool,
}

fn build_aac_encoder(sample_rate: u32, channels: u16, bitrate: u32) -> Result<AacEncoder> {
    let activate = enum_aac_encoder()?
        .ok_or_else(|| windows::core::Error::from_hresult(MF_E_TOPO_CODEC_NOT_FOUND))?;
    let mft: IMFTransform = unsafe { activate.ActivateObject()? };

    // El encoder AAC exige fijar la SALIDA antes que la entrada y solo acepta un tipo de
    // salida idéntico a uno de los que él mismo enumera; construir uno a mano o modificar el
    // enumerado (p. ej. añadiendo MF_MT_AVG_BITRATE) da MF_E_INVALIDMEDIATYPE. Por eso se
    // elige uno de sus tipos admisibles tal cual, priorizando el bytes/seg deseado y AAC
    // crudo (payload 0, lo que espera el `esds` del sink MP4).
    let want_bytes = bitrate / 8;
    let mut chosen: Option<IMFMediaType> = None;
    let mut idx = 0u32;
    loop {
        let t = match unsafe { mft.GetOutputAvailableType(0, idx) } {
            Ok(t) => t,
            Err(_) => break,
        };
        idx += 1;
        let ch = unsafe { t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0) };
        let sr = unsafe { t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0) };
        let pt = unsafe { t.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE).unwrap_or(0) };
        if ch != channels as u32 || sr != sample_rate || pt != 0 {
            continue;
        }
        let b = unsafe { t.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).unwrap_or(0) };
        if b == want_bytes {
            chosen = Some(t);
            break;
        }
        chosen.get_or_insert(t);
    }
    let out_type =
        chosen.ok_or_else(|| windows::core::Error::from_hresult(MF_E_INVALIDMEDIATYPE))?;
    unsafe { mft.SetOutputType(0, &out_type, 0)? };

    let in_type = unsafe { MFCreateMediaType()? };
    unsafe {
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        in_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)?;
        in_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
        in_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        in_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels as u32 * 2)?;
        in_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, sample_rate * channels as u32 * 2)?;
        mft.SetInputType(0, &in_type, 0)?;
    }

    let info = unsafe { mft.GetOutputStreamInfo(0)? };
    let provides_output = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;

    unsafe { let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0); }

    Ok(AacEncoder {
        mft,
        provides_output,
        out_size: info.cbSize.max(4096),
        user_data_sent: false,
    })
}

// AudioSpecificConfig y framing del AAC. El tipo de salida ya lo lleva desde que se fija, así que
// se anuncia al crear el encoder: el loopback no entrega nada mientras no suena audio, y esperar a
// la primera salida dejaba la pista de sistema sin cabecera (y fuera del clip) si se empezaba en
// silencio. La primera salida queda como respaldo por si algún encoder solo lo expone entonces.
fn announce_header(enc: &mut AacEncoder, sink: &Arc<dyn AudioSink>) {
    if enc.user_data_sent {
        return;
    }
    let Ok(mt) = (unsafe { enc.mft.GetOutputCurrentType(0) }) else { return };
    let Some(ud) = blob(&mt, &MF_MT_USER_DATA) else { return };
    sink.set_user_data(ud);
    sink.set_payload_type(unsafe { mt.GetUINT32(&MF_MT_AAC_PAYLOAD_TYPE) }.unwrap_or(0));
    enc.user_data_sent = true;
}

fn enum_aac_encoder() -> Result<Option<IMFActivate>> {
    let info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Audio,
        guidSubtype: MFAudioFormat_AAC,
    };
    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&info),
            &mut activates,
            &mut count,
        )?;
    }
    if count == 0 || activates.is_null() {
        return Ok(None);
    }
    let first = unsafe { (*activates).clone() };
    for i in 0..count as usize {
        unsafe {
            let _ = std::ptr::read(activates.add(i));
        }
    }
    unsafe { CoTaskMemFree(Some(activates as *const _)) };
    Ok(first)
}

fn encode_aac(enc: &mut AacEncoder, pcm: &[u8], time: i64, dur: i64, sink: &Arc<dyn AudioSink>) {
    let Ok(mf_buf) = (unsafe { MFCreateMemoryBuffer(pcm.len() as u32) }) else {
        return;
    };
    let ok = unsafe {
        let mut ptr: *mut u8 = std::ptr::null_mut();
        if mf_buf.Lock(&mut ptr, None, None).is_err() {
            false
        } else {
            std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
            let _ = mf_buf.Unlock();
            mf_buf.SetCurrentLength(pcm.len() as u32).is_ok()
        }
    };
    if !ok {
        return;
    }
    let Ok(sample) = (unsafe { MFCreateSample() }) else {
        return;
    };
    unsafe {
        let _ = sample.AddBuffer(&mf_buf);
        let _ = sample.SetSampleTime(time);
        let _ = sample.SetSampleDuration(dur);
    }

    for _ in 0..64 {
        match unsafe { enc.mft.ProcessInput(0, &sample, 0) } {
            Ok(()) => break,
            Err(e) if e.code() == MF_E_NOTACCEPTING => drain_aac(enc, sink),
            Err(_) => return,
        }
    }
    drain_aac(enc, sink);
}

fn drain_aac(enc: &mut AacEncoder, sink: &Arc<dyn AudioSink>) {
    loop {
        let mut out = MFT_OUTPUT_DATA_BUFFER::default();
        if !enc.provides_output {
            let (Ok(buf), Ok(sample)) =
                (unsafe { MFCreateMemoryBuffer(enc.out_size) }, unsafe { MFCreateSample() })
            else {
                break;
            };
            unsafe { let _ = sample.AddBuffer(&buf); }
            out.pSample = ManuallyDrop::new(Some(sample));
        }
        let mut status = 0u32;
        let hr = unsafe { enc.mft.ProcessOutput(0, std::slice::from_mut(&mut out), &mut status) };
        let taken = unsafe { ManuallyDrop::take(&mut out.pSample) };
        match hr {
            Ok(()) => {}
            Err(_) => break,
        }

        announce_header(enc, sink);

        if let Some(sample) = taken {
            if let Some((data, time, dur)) = read_sample(&sample) {
                sink.push(data, time, dur);
            }
        }
    }
}

fn read_sample(sample: &IMFSample) -> Option<(Vec<u8>, i64, i64)> {
    unsafe {
        let buf = sample.ConvertToContiguousBuffer().ok()?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut cur)).ok()?;
        let data = std::slice::from_raw_parts(ptr, cur as usize).to_vec();
        let _ = buf.Unlock();
        let time = sample.GetSampleTime().unwrap_or(0);
        let dur = sample.GetSampleDuration().unwrap_or(0);
        Some((data, time, dur))
    }
}

fn blob(mt: &IMFMediaType, key: &GUID) -> Option<Vec<u8>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Headers {
        user_data: Mutex<Option<Vec<u8>>>,
        payload_type: Mutex<Option<u32>>,
    }

    impl AudioSink for Headers {
        fn push(&self, _data: Vec<u8>, _time: i64, _dur: i64) {}
        fn set_user_data(&self, data: Vec<u8>) {
            *self.user_data.lock().unwrap() = Some(data);
        }
        fn set_payload_type(&self, v: u32) {
            *self.payload_type.lock().unwrap() = Some(v);
        }
    }

    // El loopback no entrega nada mientras no suena audio: la cabecera AAC tiene que conocerse
    // sin esperar a la primera salida del encoder, o la pista de sistema se descarta del clip.
    #[test]
    fn a_new_aac_encoder_announces_its_header_before_any_audio() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
        let headers = Arc::new(Headers::default());
        let sink: Arc<dyn AudioSink> = headers.clone();
        let mut enc = build_aac_encoder(48_000, 2, 160_000).unwrap();
        announce_header(&mut enc, &sink);
        let ud = headers.user_data.lock().unwrap().clone().expect("sin cabecera AAC");
        assert!(ud.len() > 12, "user data de {} bytes", ud.len());
        assert_eq!(*headers.payload_type.lock().unwrap(), Some(0));
        assert!(enc.user_data_sent);
    }

    #[test]
    fn winrt_microphone_ids_resolve_to_mmdevice_endpoints() {
        assert_eq!(
            mmdevice_id_from_winrt(r"\\?\SWD#MMDEVAPI#{0.0.1.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}#{guid}"),
            "{0.0.1.00000000}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}"
        );
        assert_eq!(mmdevice_id_from_winrt("{0.0.1.00000000}.{abc}"), "{0.0.1.00000000}.{abc}");
    }

    #[test]
    fn a_microphone_stall_is_silence_without_packets_not_a_quiet_loopback() {
        let mic = TrackKind::Microphone("mic".into());
        assert!(!mic_stalled(&mic, std::time::Duration::from_millis(500)));
        assert!(mic_stalled(&mic, MIC_STALL));
        assert!(!mic_stalled(&TrackKind::SystemLoopback, std::time::Duration::from_secs(30)));
    }

    #[test]
    fn broken_wasapi_timestamps_are_replaced_with_qpc_now() {
        let now = 50_000_000i64;
        assert_eq!(packet_timestamp(now as u64, 0, now), (now, false));
        assert_eq!(packet_timestamp(0, 0, now), (now, true));
        assert_eq!(
            packet_timestamp((now - TIMESTAMP_SLACK_HNS - 1) as u64, 0, now),
            (now, true)
        );
        let flag = AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32;
        assert_eq!(packet_timestamp(now as u64, flag, now), (now, true));
        // Deriva pequeña: se conserva el timestamp del paquete.
        assert_eq!(packet_timestamp((now - 50_000) as u64, 0, now), (now - 50_000, false));
    }

    fn input(winrt: &str, mm: &str, name: &str, active: bool) -> CaptureInput {
        CaptureInput { winrt_id: winrt.into(), mm_id: mm.into(), name: name.into(), active }
    }

    #[test]
    fn a_recreated_virtual_mic_is_matched_by_name_when_the_saved_id_goes_stale() {
        let saved = r"\\?\SWD#MMDEVAPI#{0.0.1.00000000}.{old-guid}#{iface}";
        let inputs = [
            input(saved, "{0.0.1.00000000}.{old-guid}", "SteelSeries Sonar - Microphone", false),
            input(
                r"\\?\SWD#MMDEVAPI#{0.0.1.00000000}.{new-guid}#{iface}",
                "{0.0.1.00000000}.{new-guid}",
                "SteelSeries Sonar - Microphone",
                true,
            ),
            input("other", "{0.0.1.00000000}.{phys}", "Headset Microphone", true),
        ];
        match choose_mic(saved, None, &inputs) {
            MicChoice::SameName(found) => assert_eq!(found.mm_id, "{0.0.1.00000000}.{new-guid}"),
            other => panic!("se esperaba el endpoint recreado, no {other:?}"),
        }
    }

    #[test]
    fn an_active_saved_microphone_is_kept_even_if_another_device_shares_the_name() {
        let saved = "{0.0.1.00000000}.{keep}";
        let inputs = [
            input(saved, saved, "SteelSeries Sonar - Microphone", true),
            input("new", "{0.0.1.00000000}.{new}", "SteelSeries Sonar - Microphone", true),
        ];
        match choose_mic(saved, Some("SteelSeries Sonar - Microphone"), &inputs) {
            MicChoice::Selected(found) => assert_eq!(found.mm_id, saved),
            other => panic!("debía conservarse el ID guardado, no {other:?}"),
        }
    }

    #[test]
    fn a_missing_microphone_without_a_name_match_falls_back_to_default() {
        let inputs = [input("phys", "{phys}", "Headset Microphone", true)];
        assert_eq!(choose_mic("{gone}", Some("SteelSeries Sonar - Microphone"), &inputs), MicChoice::Default);
    }
}
