use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::Manager;

#[derive(Clone, Serialize, Deserialize)]
pub struct SeenGame {
    pub name: String,
    pub steam_appid: Option<u32>,
    pub last_seen: u64,
}

fn settings_path(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("settings.json"))
}

fn read_setting(app: &tauri::AppHandle, key: &str) -> Option<String> {
    let s = std::fs::read_to_string(settings_path(app)?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    v.get(key)?.as_str().map(String::from)
}

fn read_array(app: &tauri::AppHandle, key: &str) -> Vec<String> {
    let Some(path) = settings_path(app) else { return Vec::new() };
    let Ok(s) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return Vec::new() };
    v.get(key)
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn write_setting(app: &tauri::AppHandle, key: &str, val: serde_json::Value) -> Result<(), String> {
    let path = settings_path(app).ok_or("No se pudo resolver el directorio de la app")?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut v: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    v[key] = val;
    std::fs::write(&path, v.to_string()).map_err(|e| e.to_string())
}

// Solo los clips y las capturas de fotograma se guardan en Vídeos\Flashback (visibles para el
// usuario); el resto (miniaturas, audio, índices, settings) sigue en app_data (Roaming).
fn videos_base(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().video_dir().ok().map(|d| d.join("Flashback"))
}

fn legacy_clips_dir(app: &tauri::AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .map(|d| d.join("clips"))
        .unwrap_or_default()
}

fn default_clips_dir(app: &tauri::AppHandle) -> PathBuf {
    videos_base(app)
        .map(|d| d.join("Clips"))
        .unwrap_or_else(|| legacy_clips_dir(app))
}

// Carpeta de capturas de fotograma (Vídeos\Flashback\Screenshots). Se asegura de que exista.
pub fn screenshots_dir(app: &tauri::AppHandle) -> PathBuf {
    let dir = videos_base(app).map(|d| d.join("Screenshots")).unwrap_or_else(|| {
        app.path()
            .app_data_dir()
            .map(|d| d.join("screenshots"))
            .unwrap_or_default()
    });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

// Carpeta fija para los clips editados (Vídeos\Flashback\Clips-Edit), separada de la principal.
// Se escanea en la biblioteca igual que las demás, así que los editados siguen siendo visibles.
pub fn clips_edit_dir(app: &tauri::AppHandle) -> PathBuf {
    let dir = videos_base(app).map(|d| d.join("Clips-Edit")).unwrap_or_else(|| {
        app.path()
            .app_data_dir()
            .map(|d| d.join("clips-edit"))
            .unwrap_or_default()
    });
    let _ = std::fs::create_dir_all(&dir);
    dir
}

// Carpeta ACTIVA donde se guardan los clips nuevos. Si el usuario no la ha cambiado, el valor
// por defecto es app_data/clips. Se asegura de que el directorio exista.
pub fn clips_dir(app: &tauri::AppHandle) -> PathBuf {
    let dir = read_setting(app, "clips_dir")
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_clips_dir(app));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

// Todas las carpetas que la biblioteca escanea: la por defecto, la activa y las usadas antes.
// Cambiar la carpeta solo cambia dónde se guardan los clips nuevos; los de carpetas anteriores
// se siguen listando sin moverlos. Dedupe sin distinguir mayúsculas (rutas Windows).
pub fn library_dirs(app: &tauri::AppHandle) -> Vec<PathBuf> {
    // Incluye la heredada app_data/clips para seguir mostrando los clips de usuarios que ya
    // tenían vídeos guardados ahí antes de mover el destino por defecto a Vídeos\Flashback.
    let mut dirs = vec![
        default_clips_dir(app),
        legacy_clips_dir(app),
        clips_edit_dir(app),
        clips_dir(app),
    ];
    for s in read_array(app, "library_dirs") {
        let s = s.trim();
        if !s.is_empty() {
            dirs.push(PathBuf::from(s));
        }
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|p| seen.insert(p.to_string_lossy().to_lowercase()));
    dirs
}

pub fn get_disabled_games(app: &tauri::AppHandle) -> Vec<String> {
    read_array(app, "disabled_games")
}

pub fn set_disabled_games(app: &tauri::AppHandle, games: Vec<String>) -> Result<(), String> {
    write_setting(app, "disabled_games", serde_json::json!(games))
}

pub fn get_seen_games(app: &tauri::AppHandle) -> Vec<SeenGame> {
    let Some(path) = settings_path(app) else { return Vec::new() };
    let Ok(s) = std::fs::read_to_string(path) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return Vec::new() };
    let mut games: Vec<SeenGame> = v
        .get("seen_games")
        .and_then(|a| serde_json::from_value(a.clone()).ok())
        .unwrap_or_default();
    games.sort_by_key(|g| std::cmp::Reverse(g.last_seen));
    games
}

// Registra un juego detectado. Solo escribe en disco si es nuevo o han pasado >60 s,
// para no generar I/O constante durante una sesión de juego.
pub fn record_seen_game(app: &tauri::AppHandle, name: &str, steam_appid: Option<u32>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let Some(path) = settings_path(app) else { return };
    let Ok(s) = std::fs::read_to_string(&path) else {
        let _ = write_setting(app, "seen_games", serde_json::json!([{
            "name": name, "steam_appid": steam_appid, "last_seen": now
        }]));
        return;
    };
    let mut v: serde_json::Value = serde_json::from_str(&s).unwrap_or_else(|_| serde_json::json!({}));
    let arr = v.get_mut("seen_games").and_then(|a| a.as_array_mut());

    if let Some(arr) = arr {
        if let Some(entry) = arr.iter_mut().find(|e| e.get("name").and_then(|n| n.as_str()) == Some(name)) {
            let stale = entry.get("last_seen").and_then(|t| t.as_u64())
                .map(|t| now.saturating_sub(t) >= 60)
                .unwrap_or(true);
            if !stale { return; }
            *entry = serde_json::json!({ "name": name, "steam_appid": steam_appid, "last_seen": now });
        } else {
            arr.push(serde_json::json!({ "name": name, "steam_appid": steam_appid, "last_seen": now }));
        }
    } else {
        v["seen_games"] = serde_json::json!([{ "name": name, "steam_appid": steam_appid, "last_seen": now }]);
    }

    let _ = std::fs::write(&path, v.to_string());
}

pub fn get_encoder(app: &tauri::AppHandle) -> String {
    read_setting(app, "encoder").unwrap_or_else(|| "Auto".into())
}

pub fn set_encoder(app: &tauri::AppHandle, enc: &str) -> Result<(), String> {
    write_setting(app, "encoder", serde_json::json!(enc))
}

fn read_bool(app: &tauri::AppHandle, key: &str) -> Option<bool> {
    let s = std::fs::read_to_string(settings_path(app)?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    v.get(key)?.as_bool()
}

// Rich Presence de Discord: opt-in, desactivado por defecto.
// None mientras el usuario no lo haya tocado: manda lo que dejó el instalador.
pub fn get_autostart(app: &tauri::AppHandle) -> Option<bool> {
    read_bool(app, "autostart")
}

pub fn set_autostart(app: &tauri::AppHandle, on: bool) -> Result<(), String> {
    write_setting(app, "autostart", serde_json::json!(on))
}

pub fn get_autostart_command(app: &tauri::AppHandle) -> Option<String> {
    read_setting(app, "autostart_command")
}

pub fn set_autostart_command(app: &tauri::AppHandle, cmd: &str) -> Result<(), String> {
    write_setting(app, "autostart_command", serde_json::json!(cmd))
}

pub fn get_discord_rpc(app: &tauri::AppHandle) -> bool {
    read_bool(app, "discord_rpc").unwrap_or(false)
}

pub fn set_discord_rpc(app: &tauri::AppHandle, on: bool) -> Result<(), String> {
    write_setting(app, "discord_rpc", serde_json::json!(on))
}

// Pantalla elegida para grabar (id del monitor, p. ej. \\.\DISPLAY1). Se guarda para que siga
// elegida al volver a abrir la app; None es grabar el juego detectado.
pub fn get_capture_monitor(app: &tauri::AppHandle) -> Option<String> {
    read_setting(app, "capture_monitor")
}

pub fn set_capture_monitor(app: &tauri::AppHandle, monitor: Option<&str>) -> Result<(), String> {
    write_setting(app, "capture_monitor", serde_json::json!(monitor))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToastTopic {
    Saved,
    Ready,
    Recording,
    Problems,
}

// Qué avisos en pantalla se muestran. Todo activado por defecto; `enabled` los silencia todos sin
// perder la elección individual.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct ToastPrefs {
    pub enabled: bool,
    pub saved: bool,
    pub ready: bool,
    pub recording: bool,
    pub problems: bool,
}

impl Default for ToastPrefs {
    fn default() -> Self {
        ToastPrefs { enabled: true, saved: true, ready: true, recording: true, problems: true }
    }
}

impl ToastPrefs {
    pub fn allows(&self, topic: ToastTopic) -> bool {
        self.enabled
            && match topic {
                ToastTopic::Saved => self.saved,
                ToastTopic::Ready => self.ready,
                ToastTopic::Recording => self.recording,
                ToastTopic::Problems => self.problems,
            }
    }
}

pub fn get_toast_prefs(app: &tauri::AppHandle) -> ToastPrefs {
    settings_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| serde_json::from_value(v.get("toasts")?.clone()).ok())
        .unwrap_or_default()
}

pub fn set_toast_prefs(app: &tauri::AppHandle, prefs: ToastPrefs) -> Result<(), String> {
    write_setting(app, "toasts", serde_json::to_value(prefs).map_err(|e| e.to_string())?)
}

// Nombre del archivo que eligió el usuario como sonido de "clip guardado". El audio ya convertido
// vive en app-data (ver sound.rs); sin nombre se usa el sonido de Flashback.
pub fn get_save_sound_name(app: &tauri::AppHandle) -> Option<String> {
    read_setting(app, "save_sound_name")
}

pub fn set_save_sound_name(app: &tauri::AppHandle, name: Option<&str>) -> Result<(), String> {
    write_setting(app, "save_sound_name", name.map_or(serde_json::Value::Null, |n| serde_json::json!(n)))
}

// Marca de agua en la exportación: opt-in, desactivada por defecto. La esquina se guarda como
// "tl"/"tr"/"bl"/"br" (inferior-derecha por defecto). Solo la lee el export (editor.rs).
pub fn get_watermark(app: &tauri::AppHandle) -> bool {
    read_bool(app, "watermark").unwrap_or(false)
}

pub fn set_watermark(app: &tauri::AppHandle, on: bool) -> Result<(), String> {
    write_setting(app, "watermark", serde_json::json!(on))
}

pub fn get_watermark_corner(app: &tauri::AppHandle) -> String {
    read_setting(app, "watermark_corner").unwrap_or_else(|| "br".into())
}

pub fn set_watermark_corner(app: &tauri::AppHandle, corner: &str) -> Result<(), String> {
    write_setting(app, "watermark_corner", serde_json::json!(corner))
}

// Ajustes de captura, replay, sonido y atajos. Viven aquí y no en el localStorage de la interfaz
// porque el replay se arma sin ella: con la ventana cerrada el webview no existe.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct CapturePrefs {
    pub replay: bool,
    pub seconds: u32,
    pub fps: u32,
    pub quality: String,
    pub resolution: u32,
    pub audio_mode: String,
    pub audio_apps: Vec<crate::appaudio::AudioApp>,
    pub mic: bool,
    pub mic_device: String,
    pub noise_suppression: bool,
    pub noise_level: u32,
    pub sound: String,
    pub hotkeys: HotkeyPrefs,
    // "wgc" | "dxgi". Por defecto WGC. DXGI es la alternativa sin borde amarillo.
    pub capture_method: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(default)]
pub struct HotkeyPrefs {
    pub save: String,
    pub record: String,
    pub open: String,
}

impl Default for CapturePrefs {
    fn default() -> Self {
        CapturePrefs {
            replay: true,
            seconds: 60,
            fps: 60,
            quality: "high".into(),
            resolution: 1080,
            audio_mode: "all".into(),
            audio_apps: Vec::new(),
            mic: true,
            mic_device: String::new(),
            noise_suppression: true,
            noise_level: 50,
            sound: "normal".into(),
            hotkeys: HotkeyPrefs::default(),
            capture_method: "wgc".into(),
        }
    }
}

impl Default for HotkeyPrefs {
    fn default() -> Self {
        HotkeyPrefs { save: "Alt+F8".into(), record: "Alt+F9".into(), open: "Alt+F10".into() }
    }
}

impl CapturePrefs {
    // Mismas opciones que ofrece la interfaz: un valor fuera de ellas (archivo editado a mano o de
    // otra versión) vuelve al de por defecto en vez de llegar a la captura.
    pub fn normalized(mut self) -> Self {
        let d = CapturePrefs::default();
        if ![30, 60, 120, 180, 300, 600, 900].contains(&self.seconds) {
            self.seconds = d.seconds;
        }
        if ![20, 30, 60, 120, 240].contains(&self.fps) {
            self.fps = d.fps;
        }
        if !["low", "normal", "high", "veryhigh", "ultra"].contains(&self.quality.as_str()) {
            self.quality = d.quality;
        }
        if ![480, 720, 1080, 1440, 2160].contains(&self.resolution) {
            self.resolution = d.resolution;
        }
        if !["off", "low", "normal", "high"].contains(&self.sound.as_str()) {
            self.sound = d.sound;
        }
        if !["all", "game", "apps"].contains(&self.audio_mode.as_str()) {
            self.audio_mode = d.audio_mode;
        }
        if self.capture_method == "dxgi" {
            self.capture_method = "dxgi".into();
        } else {
            // "auto" de instalaciones intermedias y cualquier valor raro vuelven a WGC.
            self.capture_method = "wgc".into();
        }
        self.audio_apps.retain(|a| !a.exe.trim().is_empty());
        let mut seen = std::collections::HashSet::new();
        self.audio_apps.retain(|a| seen.insert(a.exe.to_lowercase()));
        self.noise_level = self.noise_level.min(100);
        self
    }

    pub fn sound_gain(&self) -> f32 {
        match self.sound.as_str() {
            "off" => 0.0,
            "low" => 0.25,
            "high" => 1.0,
            _ => 0.55,
        }
    }
}

// None hasta que la interfaz pasa por primera vez sus ajustes del localStorage (instalaciones
// anteriores a que vivieran aquí).
pub fn get_capture_prefs(app: &tauri::AppHandle) -> Option<CapturePrefs> {
    let s = std::fs::read_to_string(settings_path(app)?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    serde_json::from_value::<CapturePrefs>(v.get("capture")?.clone()).ok().map(CapturePrefs::normalized)
}

pub fn set_capture_prefs(app: &tauri::AppHandle, prefs: &CapturePrefs) -> Result<(), String> {
    write_setting(app, "capture", serde_json::to_value(prefs).map_err(|e| e.to_string())?)
}

// Idioma de la interfaz: "en" por defecto. Lo lee también el backend (estados del RPC).
pub fn get_language(app: &tauri::AppHandle) -> String {
    read_setting(app, "language").unwrap_or_else(|| "en".into())
}

pub fn set_language(app: &tauri::AppHandle, lang: &str) -> Result<(), String> {
    write_setting(app, "language", serde_json::json!(lang))
}

fn onboarding_should_show(marker: Option<&str>, legacy_data_exists: bool) -> bool {
    match marker {
        Some("in_progress") => true,
        Some("completed" | "skipped" | "legacy") => false,
        Some(_) => false,
        None => !legacy_data_exists,
    }
}

fn with_onboarding_marker(mut settings: serde_json::Value, marker: &str) -> serde_json::Value {
    settings["onboarding"] = serde_json::Value::String(marker.to_string());
    settings
}

pub fn begin_onboarding(app: &tauri::AppHandle, legacy_local_data: bool) -> Result<bool, String> {
    let path = settings_path(app).ok_or("No se pudo resolver el directorio de la app")?;
    let exists = path.exists();
    let settings = if exists {
        match std::fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) if value.is_object() => Some(value),
                // Un archivo antiguo ilegible no es prueba de una instalación nueva y no se
                // sobrescribe al decidir el onboarding.
                _ => return Ok(false),
            },
            Err(error) => return Err(error.to_string()),
        }
    } else {
        None
    };
    let marker = settings
        .as_ref()
        .and_then(|value| value.get("onboarding"))
        .and_then(serde_json::Value::as_str);

    if !onboarding_should_show(marker, exists || legacy_local_data) {
        if marker.is_none() && (exists || legacy_local_data) {
            let value = settings.unwrap_or_else(|| serde_json::json!({}));
            let value = with_onboarding_marker(value, "legacy");
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, value.to_string()).map_err(|error| error.to_string())?;
        }
        return Ok(false);
    }

    if marker.is_none() {
        let value = settings.unwrap_or_else(|| serde_json::json!({}));
        let value = with_onboarding_marker(value, "in_progress");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(&path, value.to_string()).map_err(|error| error.to_string())?;
    }
    Ok(true)
}

pub fn finish_onboarding(app: &tauri::AppHandle, skipped: bool) -> Result<(), String> {
    let path = settings_path(app).ok_or("No se pudo resolver el directorio de la app")?;
    let settings = match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str::<serde_json::Value>(&raw)
            .map_err(|error| format!("No se pudieron leer los ajustes actuales: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(error) => return Err(error.to_string()),
    };
    if !settings.is_object() {
        return Err("Los ajustes actuales tienen un formato no compatible".to_string());
    }
    let marker = if skipped { "skipped" } else { "completed" };
    let settings = with_onboarding_marker(settings, marker);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&path, settings.to_string()).map_err(|error| error.to_string())
}

pub fn set_clips_dir(app: &tauri::AppHandle, dir: &str) -> Result<(), String> {
    let path = PathBuf::from(dir);
    std::fs::create_dir_all(&path).map_err(|e| format!("No se pudo crear la carpeta: {e}"))?;
    write_setting(app, "clips_dir", serde_json::json!(dir))?;
    // Recordar la carpeta para seguir mostrando sus clips aunque más tarde se cambie de nuevo.
    let mut history = read_array(app, "library_dirs");
    let lower = dir.to_lowercase();
    if !history.iter().any(|x| x.to_lowercase() == lower) {
        history.push(dir.to_string());
        write_setting(app, "library_dirs", serde_json::json!(history))?;
    }
    allow_asset_scopes(app);
    Ok(())
}

// El protocolo `asset` solo sirve archivos dentro de su scope; sin esto, el editor no podría
// reproducir clips ni leer las capturas (para copiarlas) guardadas fuera de app_data. Se amplía
// en runtime a todas las carpetas de la biblioteca y a la de capturas (al arrancar y al cambiar).
pub fn allow_asset_scopes(app: &tauri::AppHandle) {
    let scope = app.asset_protocol_scope();
    for dir in library_dirs(app) {
        let _ = scope.allow_directory(dir, false);
    }
    let _ = scope.allow_directory(screenshots_dir(app), false);
}

#[cfg(windows)]
pub fn pick_folder() -> Result<Option<String>, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| e.to_string())?;
            let opts = dialog.GetOptions().map_err(|e| e.to_string())?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS)
                .map_err(|e| e.to_string())?;
            // Show devuelve error si el usuario cancela: en ese caso no hay carpeta elegida.
            if dialog.Show(Some(HWND::default())).is_err() {
                return Ok(None);
            }
            let item: IShellItem = dialog.GetResult().map_err(|e| e.to_string())?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| e.to_string())?;
            let path = pwstr.to_string().map_err(|e| e.to_string());
            CoTaskMemFree(Some(pwstr.0 as *const _));
            Ok(Some(path?))
        })();
        CoUninitialize();
        result
    }
}

#[cfg(not(windows))]
pub fn pick_folder() -> Result<Option<String>, String> {
    Err("El selector de carpeta solo está disponible en Windows".into())
}

pub fn pick_audio_file(filter_name: &str) -> Result<Option<String>, String> {
    pick_file(filter_name, "*.wav;*.mp3;*.m4a;*.aac;*.flac;*.wma;*.ogg")
}

#[cfg(windows)]
pub fn pick_file(filter_name: &str, pattern: &str) -> Result<Option<String>, String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SIGDN_FILESYSPATH};

    let name = HSTRING::from(filter_name);
    let spec = HSTRING::from(pattern);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<String>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| e.to_string())?;
            let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }];
            dialog.SetFileTypes(&filters).map_err(|e| e.to_string())?;
            if dialog.Show(Some(HWND::default())).is_err() {
                return Ok(None);
            }
            let item: IShellItem = dialog.GetResult().map_err(|e| e.to_string())?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| e.to_string())?;
            let path = pwstr.to_string().map_err(|e| e.to_string());
            CoTaskMemFree(Some(pwstr.0 as *const _));
            Ok(Some(path?))
        })();
        CoUninitialize();
        result
    }
}

#[cfg(not(windows))]
pub fn pick_file(_filter_name: &str, _pattern: &str) -> Result<Option<String>, String> {
    Err("El selector de archivos solo está disponible en Windows".into())
}

#[cfg(test)]
mod toast_prefs_tests {
    use super::*;

    #[test]
    fn missing_fields_default_to_on_and_the_master_switch_wins() {
        let p: ToastPrefs = serde_json::from_str(r#"{"ready": false}"#).unwrap();
        assert!(p.allows(ToastTopic::Saved));
        assert!(!p.allows(ToastTopic::Ready));
        let off = ToastPrefs { enabled: false, ..ToastPrefs::default() };
        assert!(!off.allows(ToastTopic::Saved));
        assert!(!off.allows(ToastTopic::Problems));
    }
}

#[cfg(test)]
mod onboarding_tests {
    use super::*;

    #[test]
    fn first_run_starts_but_existing_installations_do_not() {
        assert!(onboarding_should_show(None, false));
        assert!(!onboarding_should_show(None, true));
        assert!(onboarding_should_show(Some("in_progress"), true));
    }

    #[test]
    fn completed_and_skipped_onboarding_stay_closed() {
        assert!(!onboarding_should_show(Some("completed"), false));
        assert!(!onboarding_should_show(Some("skipped"), false));
        assert!(!onboarding_should_show(Some("legacy"), false));
    }

    #[test]
    fn onboarding_marker_preserves_existing_preferences() {
        let existing = serde_json::json!({
            "encoder": "NVENC",
            "language": "es",
            "capture": { "fps": 120, "quality": "ultra" }
        });
        let skipped = with_onboarding_marker(existing.clone(), "skipped");
        assert_eq!(skipped["onboarding"], "skipped");
        assert_eq!(skipped["encoder"], existing["encoder"]);
        assert_eq!(skipped["language"], existing["language"]);
        assert_eq!(skipped["capture"], existing["capture"]);

        let completed = with_onboarding_marker(existing.clone(), "completed");
        assert_eq!(completed["onboarding"], "completed");
        assert_eq!(completed["capture"], existing["capture"]);
    }
}
