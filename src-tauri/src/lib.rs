mod appaudio;
mod audiomix;
mod artwork;
mod autostart;
#[cfg(target_os = "windows")]
mod audio;
mod cache;
mod capture;
mod clipmeta;
mod config;
mod denoise;
mod detect;
mod discord;
mod dragdrop;
mod editor;
mod hotkeys;
mod edits;
mod library;
mod logs;
mod look;
mod mp4index;
mod mp4mux;
mod playlists;
mod reframe;
mod session;
mod share;
mod sound;
#[cfg(target_os = "windows")]
mod overlay;
mod thumbnail;
#[cfg(target_os = "windows")]
mod toast;
mod watermark;

/// GitHub in-app updates stay on unless this is a Microsoft Store build.
#[tauri::command]
fn github_updater_enabled() -> bool {
    cfg!(not(feature = "microsoft-store"))
}

#[tauri::command]
async fn game_hero(
    app: tauri::AppHandle,
    name: String,
    steam_appid: Option<u32>,
) -> Option<String> {
    artwork::game_hero(&app, &name, steam_appid).await
}

#[tauri::command]
async fn game_icon(
    app: tauri::AppHandle,
    name: String,
    steam_appid: Option<u32>,
) -> Option<String> {
    artwork::game_icon(&app, &name, steam_appid).await
}

#[tauri::command]
async fn detect_game(app: tauri::AppHandle) -> Option<detect::DetectedGame> {
    detect::detect_game(&app).await
}

#[tauri::command]
fn get_seen_games(app: tauri::AppHandle) -> Vec<config::SeenGame> {
    config::get_seen_games(&app)
}

#[tauri::command]
fn get_disabled_games(app: tauri::AppHandle) -> Vec<String> {
    config::get_disabled_games(&app)
}

#[tauri::command]
fn set_disabled_games(app: tauri::AppHandle, games: Vec<String>) -> Result<(), String> {
    config::set_disabled_games(&app, games)?;
    session::poke();
    Ok(())
}

#[tauri::command]
fn list_monitors() -> Vec<capture::MonitorInfo> {
    capture::list_monitors()
}

#[tauri::command]
fn list_audio_inputs() -> Vec<capture::AudioInput> {
    capture::list_audio_inputs()
}

#[tauri::command]
fn get_encoder(app: tauri::AppHandle) -> String {
    config::get_encoder(&app)
}

#[tauri::command]
async fn encoder_options() -> Result<capture::EncoderOptions, String> {
    tokio::task::spawn_blocking(capture::encoder_options)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn set_encoder(app: tauri::AppHandle, enc: String) -> Result<(), String> {
    config::set_encoder(&app, &enc)
}

#[tauri::command]
fn get_autostart() -> bool {
    autostart::enabled()
}

#[tauri::command]
fn set_autostart(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    autostart::set(&app, enabled)
}

#[tauri::command]
fn get_discord_rpc(app: tauri::AppHandle) -> bool {
    config::get_discord_rpc(&app)
}

#[tauri::command]
fn set_discord_rpc(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    config::set_discord_rpc(&app, enabled)?;
    discord::set_enabled(enabled);
    Ok(())
}

#[tauri::command]
fn get_language(app: tauri::AppHandle) -> String {
    config::get_language(&app)
}

#[tauri::command]
fn set_language(app: tauri::AppHandle, lang: String) -> Result<(), String> {
    config::set_language(&app, &lang)
}

#[tauri::command]
fn begin_onboarding(app: tauri::AppHandle, legacy_local_data: bool) -> Result<bool, String> {
    config::begin_onboarding(&app, legacy_local_data)
}

#[tauri::command]
fn finish_onboarding(app: tauri::AppHandle, skipped: bool) -> Result<(), String> {
    config::finish_onboarding(&app, skipped)
}

#[tauri::command]
fn get_watermark(app: tauri::AppHandle) -> bool {
    config::get_watermark(&app)
}

#[tauri::command]
fn set_watermark(app: tauri::AppHandle, on: bool) -> Result<(), String> {
    config::set_watermark(&app, on)
}

#[tauri::command]
fn get_watermark_corner(app: tauri::AppHandle) -> String {
    config::get_watermark_corner(&app)
}

#[tauri::command]
fn set_watermark_corner(app: tauri::AppHandle, corner: String) -> Result<(), String> {
    config::set_watermark_corner(&app, &corner)
}

// Los comandos de captura van fuera del hilo principal: un comando síncrono de Tauri corre en él,
// y construir el pipeline, pararlo o muxear un replay de minutos congelaba la ventana (y retenía
// los atajos globales, que también llegan por ese hilo) mientras duraba.
async fn off_main<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| format!("Error interno: {e}"))
}

// Botón de grabar de la barra: mismo camino que el atajo, con los ajustes que ya tiene Rust.
#[tauri::command]
async fn toggle_recording(app: tauri::AppHandle) -> Result<(), String> {
    off_main(move || hotkeys::toggle_recording(&app)).await
}

#[tauri::command]
async fn stop_capture() -> Option<String> {
    off_main(capture::stop).await.ok().flatten()
}

#[tauri::command]
fn capture_status() -> capture::CaptureStatus {
    capture::status()
}

#[tauri::command]
fn get_capture_prefs() -> Option<config::CapturePrefs> {
    session::prefs()
}

// Asíncrono: registrar los atajos pasa por el hilo principal y espera su respuesta, y un comando
// síncrono ya corre en él.
#[tauri::command]
async fn set_capture_prefs(app: tauri::AppHandle, prefs: config::CapturePrefs) -> Result<Vec<String>, String> {
    session::set_prefs(&app, prefs)
}

#[tauri::command]
fn get_capture_monitor() -> Option<String> {
    session::monitor()
}

#[tauri::command]
fn set_capture_monitor(app: tauri::AppHandle, monitor: Option<String>) {
    let _ = config::set_capture_monitor(&app, monitor.as_deref());
    session::set_monitor(monitor);
}

#[tauri::command]
async fn pause_hotkeys(app: tauri::AppHandle, paused: bool) {
    hotkeys::set_paused(&app, paused);
}

#[tauri::command]
fn hotkey_failures() -> Vec<String> {
    hotkeys::failed()
}

// La interfaz lo pide al quedar oculta, después de guardar lo pendiente y de que acabe un export.
// Destruir el webview cierra sus procesos y libera su memoria (unos 370 MB); al volver a abrir la
// ventana se crea de nuevo.
#[tauri::command]
fn release_ui(app: tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        if !w.is_visible().unwrap_or(true) {
            log::info!("interfaz descargada (ventana en la bandeja)");
            let _ = w.destroy();
        }
    }
}

#[tauri::command]
async fn stop_replay() {
    let _ = off_main(capture::stop_replay).await;
}

#[tauri::command]
async fn save_replay(source: String) -> Option<String> {
    off_main(move || capture::save_replay(&source)).await.ok().flatten()
}

#[tauri::command]
fn replay_active() -> bool {
    capture::replay_active()
}

#[tauri::command]
async fn prepare_clip_audio(app: tauri::AppHandle, path: String) -> Result<editor::ClipAudio, String> {
    use tauri::Manager;
    let audio_dir = app.path().app_data_dir()
        .map_err(|e| e.to_string())?
        .join("audio");
    std::fs::create_dir_all(&audio_dir).map_err(|e| e.to_string())?;
    let audio_dir = audio_dir.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || editor::prepare_clip_audio(path, audio_dir))
        .await
        .map_err(|e| format!("Error interno: {e}"))?
}

fn edit_index(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("edits.json"))
}

#[tauri::command]
fn load_clip_edit(app: tauri::AppHandle, path: String) -> Result<editor::ClipEdit, String> {
    editor::load_edit(edit_index(&app)?.to_string_lossy().into_owned(), path)
}

#[tauri::command]
fn clips_with_edits(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    Ok(editor::edited_paths(&edit_index(&app)?))
}

#[tauri::command]
fn save_clip_edit(app: tauri::AppHandle, path: String, edit: editor::ClipEdit) -> Result<bool, String> {
    editor::save_edit(edit_index(&app)?.to_string_lossy().into_owned(), path, edit)
}

#[tauri::command]
async fn keyframe_times(path: String) -> Result<Vec<f64>, String> {
    tokio::task::spawn_blocking(move || editor::keyframe_times(path))
        .await
        .map_err(|e| format!("Error interno: {e}"))?
}

#[tauri::command]
async fn frame_times(path: String) -> Result<Vec<f64>, String> {
    tokio::task::spawn_blocking(move || editor::frame_times(path))
        .await
        .map_err(|e| format!("Error interno: {e}"))?
}

#[tauri::command]
async fn clip_fps(path: String) -> Result<u32, String> {
    tokio::task::spawn_blocking(move || editor::clip_fps(path))
        .await
        .map_err(|e| format!("Error interno: {e}"))?
}

// Export del editor en curso: el botón de cancelar lo aborta y el backend borra el archivo a medias.
static EXPORT_CANCEL: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
    std::sync::Mutex::new(None);

#[tauri::command]
fn export_cancel() {
    if let Some(flag) = EXPORT_CANCEL.lock().unwrap_or_else(|e| e.into_inner()).take() {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tauri::command]
async fn export_clip(
    app: tauri::AppHandle,
    src: String,
    dst: String,
    edit: editor::ClipEdit,
) -> Result<(), String> {
    use tauri::Emitter;
    // Marca de agua: solo si está activada. Se hornea únicamente aquí (export), nunca en captura.
    let watermark = config::get_watermark(&app).then(|| config::get_watermark_corner(&app));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    *EXPORT_CANCEL.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
    let meta = (clipmeta_index(&app)?, clip_covers_dir(&app)?, src.clone(), dst.clone());
    tokio::task::spawn_blocking(move || {
        editor::export_clip(src, dst, edit, watermark, None, None, Some(cancel), move |p: f32| {
            let _ = app.emit("export-progress", p);
        })
    })
    .await
    .map_err(|e| format!("Error interno: {e}"))??;
    let (index, covers, src, dst) = meta;
    clipmeta::inherit(&index, &covers, &src, &dst)
}

// Decide qué archivo se arrastra al compartir. El camino rápido —clip sin cortes, sin preset de
// tamaño y sin marca de agua— devuelve el original sin tocar nada, que es el caso habitual desde la
// biblioteca. Lo demás se materializa en un temporal cacheado, siempre por el export (§2: el único
// camino que recodifica).
#[tauri::command]
async fn share_prepare(
    app: tauri::AppHandle,
    src: String,
    edit: editor::ClipEdit,
    target_bytes: Option<u64>,
    watermark: bool,
) -> Result<String, String> {
    use tauri::Emitter;
    let path = std::path::PathBuf::from(&src);
    if !path.is_file() {
        return Err("El archivo ya no existe".into());
    }
    let duration = library::clip_duration_secs(&path).unwrap_or(0.0);
    let corner = watermark.then(|| config::get_watermark_corner(&app));

    if target_bytes.is_none() && corner.is_none() && share::shares_original(&path, &edit, duration) {
        return Ok(src);
    }

    let dir = share::dir(&app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dst = dir.join(share::cache_name(&path, &edit, target_bytes, corner.as_deref()));
    if dst.metadata().map(|m| m.len() > 0).unwrap_or(false) {
        return Ok(dst.to_string_lossy().into_owned());
    }

    let (bitrate, max_height) = match target_bytes {
        Some(bytes) => {
            let (mut w, mut h, fps, src_bps) = editor::clip_dims(src.clone())?;
            if let Some((ow, oh)) = edit.format.stretch() {
                w = ow;
                h = oh;
            }
            // El presupuesto se reparte sobre lo que realmente se conserva, no sobre el clip entero:
            // si hay cortes, el material a codificar es más corto y le toca más bitrate.
            let kept: f64 = edit
                .segments
                .iter()
                .filter(|s| !s.disabled.unwrap_or(false))
                .map(|s| (s.end_ms - s.start_ms).max(0.0) / 1000.0)
                .sum();
            let t = share::plan(bytes, if kept > 0.0 { kept } else { duration }, w, h, fps, src_bps);
            (Some(t.bitrate), t.max_height)
        }
        None => (None, None),
    };

    let dst_str = dst.to_string_lossy().into_owned();
    let out = dst_str.clone();
    let cancel = share::begin_job();
    tokio::task::spawn_blocking(move || {
        editor::export_clip(src, dst_str, edit, corner, bitrate, max_height, Some(cancel), move |p: f32| {
            let _ = app.emit("share-progress", p);
        })
    })
    .await
    .map_err(|e| format!("Error interno: {e}"))??;
    Ok(out)
}

#[tauri::command]
fn share_cancel() {
    share::cancel_current();
}

// SHDoDragDrop es modal y exige STA con OLE inicializado y la captura del ratón, así que solo
// funciona en el hilo del bucle de eventos; los comandos de Tauri corren en el runtime async (MTA).
// Bloquea ese hilo mientras dura el arrastre —igual que el Explorador—, pero la captura, el encoder
// y el audio viven en sus propios hilos y siguen corriendo sin enterarse.
#[tauri::command]
async fn start_file_drag(
    app: tauri::AppHandle,
    path: String,
    thumb_src: Option<String>,
) -> Result<bool, String> {
    use tauri::Manager;
    if !std::path::Path::new(&path).is_file() {
        return Err("El archivo ya no existe".into());
    }
    let hwnd = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize)
        .unwrap_or(0);
    // La miniatura es la del clip de origen, no la del archivo que se arrastra: con un preset de
    // tamaño ese es un temporal recodificado que no tiene miniatura propia.
    let thumb = thumb_src
        .and_then(|c| thumb_path_for(&app, &c))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned());
    // Canal asíncrono a propósito: el arrastre dura lo que el usuario tarde en soltar, y esperarlo
    // con un recv() bloqueante dejaría atascado un worker de tokio (y con él otros comandos).
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(dragdrop::drag(hwnd, &path, thumb.as_deref()));
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

// En el hilo principal por lo mismo que el arrastre: el portapapeles OLE necesita un hilo STA.
#[tauri::command]
async fn copy_file_to_clipboard(app: tauri::AppHandle, path: String) -> Result<(), String> {
    if !std::path::Path::new(&path).is_file() {
        return Err("El archivo ya no existe".into());
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(dragdrop::copy(&path));
    })
    .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}

// Ruta de la miniatura cacheada de un clip. La comparten el comando que la genera y el arrastre,
// que la reutiliza como imagen bajo el cursor: si los dos no derivan el nombre igual, el arrastre
// se quedaría sin imagen aunque la miniatura ya exista. Tamaño y fecha entran en el nombre: un
// archivo nuevo en la ruta de uno borrado (otro export con el mismo nombre) no hereda su miniatura.
fn thumb_path_for(app: &tauri::AppHandle, clip: &str) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    use tauri::Manager;
    let dir = app.path().app_data_dir().ok()?.join("thumbs");
    let mut h = std::collections::hash_map::DefaultHasher::new();
    clip.hash(&mut h);
    if let Ok(m) = std::fs::metadata(clip) {
        m.len().hash(&mut h);
        m.modified().ok().hash(&mut h);
    }
    Some(dir.join(format!("{:016x}.jpg", h.finish())))
}

#[tauri::command]
async fn clip_thumbnail(app: tauri::AppHandle, path: String) -> Result<String, String> {
    let dst = thumb_path_for(&app, &path).ok_or("No hay carpeta de datos")?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let thumb_path = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let ready = dst.metadata().map(|m| m.len() > 0).unwrap_or(false);
        if !ready {
            thumbnail::generate(path, dst.to_string_lossy().into_owned(), 0)?;
        }
        Ok(dst.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| format!("Error interno: {e}"))?;
    thumb_path
}

// Sin caché en disco: generarla cuesta una fracción de segundo y el frontend conserva las de los
// últimos clips abiertos durante la sesión.
#[tauri::command]
async fn clip_filmstrip(path: String) -> Result<tauri::ipc::Response, String> {
    let strip = tokio::task::spawn_blocking(move || thumbnail::filmstrip(path, 72, 180))
        .await
        .map_err(|e| format!("Error interno: {e}"))??;
    Ok(tauri::ipc::Response::new(strip.into_bytes()))
}

#[tauri::command]
async fn capture_frame(app: tauri::AppHandle, path: String, time_ms: f64) -> Result<String, String> {
    let dir = config::screenshots_dir(&app);
    tokio::task::spawn_blocking(move || -> Result<String, String> {
        let stem = std::path::Path::new(&path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("clip");
        let dst = dir
            .join(format!("{stem}_{}.png", time_ms.max(0.0).round() as i64))
            .to_string_lossy()
            .into_owned();
        thumbnail::capture(path.clone(), dst.clone(), time_ms)?;
        Ok(dst)
    })
    .await
    .map_err(|e| format!("Error interno: {e}"))?
}

#[tauri::command]
fn rename_clip(app: tauri::AppHandle, path: String, new_name: String) -> Result<String, String> {
    let new_path = library::rename_clip(&path, &new_name, &edit_index(&app)?)?;
    playlists::rekey(&playlist_index(&app)?, &path, &new_path);
    clipmeta::rekey(&clipmeta_index(&app)?, &path, &new_path);
    Ok(new_path)
}

#[tauri::command]
fn delete_clip(app: tauri::AppHandle, path: String) -> Result<(), String> {
    delete_clips(app, vec![path])
}

#[tauri::command]
fn delete_clips(app: tauri::AppHandle, paths: Vec<String>) -> Result<(), String> {
    library::delete_clips(&paths, &edit_index(&app)?)?;
    playlists::forget(&playlist_index(&app)?, &paths);
    clipmeta::forget(&clipmeta_index(&app)?, &paths);
    Ok(())
}

fn app_data(app: &tauri::AppHandle, name: &str) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join(name))
}

fn clipmeta_index(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app_data(app, "clipmeta.json")
}

fn clip_covers_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    app_data(app, "clip-covers")
}

#[tauri::command]
async fn search_games(app: tauri::AppHandle, query: String) -> Vec<String> {
    detect::search_games(&app, &query).await
}

#[tauri::command]
async fn search_icon(app: tauri::AppHandle, name: String) -> Option<String> {
    artwork::search_icon(&app, &name).await
}

#[tauri::command]
fn set_clip_game(app: tauri::AppHandle, paths: Vec<String>, game: Option<String>) -> Result<(), String> {
    clipmeta::set_game(&clipmeta_index(&app)?, &paths, game.as_deref())
}

#[tauri::command]
// Igual que la portada de playlist: el PNG va como cuerpo binario. Las rutas viajan en una
// cabecera codificada (JSON + encodeURIComponent) porque un nombre de clip puede llevar
// caracteres que una cabecera HTTP no admite.
fn set_clip_cover(app: tauri::AppHandle, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("La portada tiene que llegar como bytes".into());
    };
    let raw = request
        .headers()
        .get("x-clip-paths")
        .and_then(|v| v.to_str().ok())
        .ok_or("Faltan las rutas de los clips")?;
    let json = urlencoding::decode(raw).map_err(|e| e.to_string())?;
    let paths: Vec<String> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    clipmeta::set_cover(&clipmeta_index(&app)?, &clip_covers_dir(&app)?, &paths, bytes)
}

#[tauri::command]
fn clear_clip_cover(app: tauri::AppHandle, paths: Vec<String>) -> Result<(), String> {
    clipmeta::clear_cover(&clipmeta_index(&app)?, &paths)
}

fn playlist_index(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("playlists.json"))
}

#[tauri::command]
fn list_playlists(app: tauri::AppHandle) -> Result<Vec<playlists::Playlist>, String> {
    Ok(playlists::list(&playlist_index(&app)?))
}

#[tauri::command]
fn create_playlist(
    app: tauri::AppHandle,
    name: String,
    description: String,
) -> Result<playlists::Playlist, String> {
    playlists::create(&playlist_index(&app)?, &name, &description)
}

#[tauri::command]
fn update_playlist(
    app: tauri::AppHandle,
    id: String,
    name: String,
    description: String,
) -> Result<(), String> {
    playlists::update(&playlist_index(&app)?, &id, &name, &description)
}

fn playlist_covers_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("playlist-covers"))
}

#[tauri::command]
// El PNG llega como cuerpo binario de la petición y el id en una cabecera: como argumento
// Vec<u8> viajaba serializado en JSON como un array de números, uno por byte.
fn set_playlist_cover(app: tauri::AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("La portada tiene que llegar como bytes".into());
    };
    let id = request
        .headers()
        .get("x-playlist-id")
        .and_then(|v| v.to_str().ok())
        .ok_or("Falta el id de la playlist")?;
    playlists::set_cover(&playlist_index(&app)?, &playlist_covers_dir(&app)?, id, bytes)
}

#[tauri::command]
fn clear_playlist_cover(app: tauri::AppHandle, id: String) -> Result<(), String> {
    playlists::clear_cover(&playlist_index(&app)?, &id)
}

#[tauri::command]
fn reorder_playlists(app: tauri::AppHandle, ids: Vec<String>) -> Result<(), String> {
    playlists::reorder(&playlist_index(&app)?, &ids)
}

#[tauri::command]
fn delete_playlist(app: tauri::AppHandle, id: String) -> Result<(), String> {
    playlists::remove(&playlist_index(&app)?, &id)
}

#[tauri::command]
fn playlist_add_clips(app: tauri::AppHandle, id: String, paths: Vec<String>) -> Result<(), String> {
    playlists::add_clips(&playlist_index(&app)?, &id, &paths)
}

#[tauri::command]
fn playlist_remove_clips(app: tauri::AppHandle, id: String, paths: Vec<String>) -> Result<(), String> {
    playlists::remove_clips(&playlist_index(&app)?, &id, &paths)
}

#[tauri::command]
fn playlist_restore_clips(
    app: tauri::AppHandle,
    id: String,
    entries: Vec<(usize, playlists::ClipRef)>,
) -> Result<(), String> {
    playlists::restore_clips(&playlist_index(&app)?, &id, entries)
}

#[tauri::command]
fn playlist_set_clips(app: tauri::AppHandle, id: String, paths: Vec<String>) -> Result<(), String> {
    playlists::set_clips(&playlist_index(&app)?, &id, paths)
}

#[tauri::command]
fn playlist_mark_seen(app: tauri::AppHandle, id: String, path: String) -> Result<(), String> {
    playlists::mark_seen(&playlist_index(&app)?, &id, &path)
}

#[tauri::command]
async fn list_clips(
    app: tauri::AppHandle,
    offset: Option<usize>,
    limit: Option<usize>,
    oldest: Option<bool>,
) -> Result<library::ClipPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let files = library::scan_clips(config::library_dirs(&app));
        let offset = offset.unwrap_or(0);
        // La limpieza necesita TODAS las rutas, también las de páginas aún sin cargar.
        let paths = (offset == 0 && !files.is_empty())
            .then(|| files.iter().map(|f| f.path()).collect::<Vec<_>>());
        let mut page = library::clip_page(files, offset, limit, oldest.unwrap_or(false));
        if let Ok(index) = clipmeta_index(&app) {
            library::apply_meta(&mut page.clips, &clipmeta::all(&index));
        }
        if let Some(paths) = paths {
            std::thread::spawn(move || prune_thumbs(&app, &paths));
        }
        page
    })
    .await
    .map_err(|e| e.to_string())
}

// Borra las miniaturas de clips que ya no existen o que cambiaron (su nombre ya no coincide).
fn prune_thumbs(app: &tauri::AppHandle, clips: &[String]) {
    let keep: std::collections::HashSet<std::path::PathBuf> =
        clips.iter().filter_map(|c| thumb_path_for(app, c)).collect();
    let Some(dir) = keep.iter().next().and_then(|p| p.parent()).map(|d| d.to_path_buf()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "jpg") && !keep.contains(&p) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[tauri::command]
fn clips_dir(app: tauri::AppHandle) -> String {
    config::clips_dir(&app).to_string_lossy().into_owned()
}

#[tauri::command]
fn set_clips_dir(app: tauri::AppHandle, dir: String) -> Result<(), String> {
    config::set_clips_dir(&app, &dir)
}

#[tauri::command]
async fn cache_usage(app: tauri::AppHandle) -> Result<Vec<cache::Usage>, String> {
    tokio::task::spawn_blocking(move || cache::usage(&app))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn clear_cache(app: tauri::AppHandle) -> Result<(), String> {
    cache::clear(&app).await
}

// Desde Rust y no con el plugin en la interfaz: la carpeta de clips puede estar en cualquier
// sitio y el permiso de abrir rutas del frontend solo cubre Vídeos y app-data.
#[tauri::command]
fn open_clips_dir(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = config::clips_dir(&app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn open_logs_dir() -> Result<(), String> {
    let file = logs::file().ok_or("Sin carpeta de logs")?;
    if file.is_file() {
        tauri_plugin_opener::reveal_item_in_dir(&file).map_err(|e| e.to_string())
    } else {
        let dir = logs::dir().ok_or("Sin carpeta de logs")?;
        tauri_plugin_opener::open_path(dir, None::<&str>).map_err(|e| e.to_string())
    }
}

// Errores de la interfaz que nadie capturó: sin esto un fallo del frontend no deja rastro.
#[tauri::command]
fn log_ui(message: String) {
    let message: String = message.chars().take(2000).collect();
    log::error!(target: "ui", "{message}");
}

#[tauri::command]
fn get_toast_prefs(app: tauri::AppHandle) -> config::ToastPrefs {
    config::get_toast_prefs(&app)
}

#[tauri::command]
fn set_toast_prefs(app: tauri::AppHandle, prefs: config::ToastPrefs) -> Result<(), String> {
    config::set_toast_prefs(&app, prefs)
}

#[tauri::command]
fn get_save_sound_name(app: tauri::AppHandle) -> Option<String> {
    config::get_save_sound_name(&app)
}

#[tauri::command]
fn test_save_sound() {
    sound::play();
}

// Abre el selector y deja el archivo elegido como borrador para escoger su tramo de 2 s. None si
// se canceló el selector.
#[tauri::command]
fn audio_apps_supported() -> bool {
    appaudio::supported()
}

#[tauri::command]
async fn audio_sessions() -> Vec<appaudio::AudioAppInfo> {
    tokio::task::spawn_blocking(|| with_com(appaudio::audio_sessions)).await.unwrap_or_default()
}

#[tauri::command]
async fn pick_audio_app(filter_name: String) -> Result<Option<appaudio::AudioAppInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let Some(path) = config::pick_file(&filter_name, "*.exe")? else {
            return Ok(None);
        };
        Ok(with_com(|| appaudio::app_from_path(&path)))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn audio_app_icon(app: tauri::AppHandle, exe: String, path: Option<String>) -> Option<String> {
    let dir = app_data(&app, "app-icons").ok()?;
    tokio::task::spawn_blocking(move || with_com(|| appaudio::app_icon(&dir, &exe, path.as_deref())))
        .await
        .ok()
        .flatten()
}

fn with_com<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let out = f();
        if init {
            CoUninitialize();
        }
        out
    }
    #[cfg(not(target_os = "windows"))]
    f()
}

#[tauri::command]
async fn pick_save_sound(filter_name: String) -> Result<Option<sound::DraftInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let Some(src) = config::pick_audio_file(&filter_name)? else {
            return Ok(None);
        };
        sound::open_draft(&src).map(Some)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn preview_save_sound(start_ms: u64, len_ms: u64) {
    sound::preview_draft(start_ms, len_ms);
}

#[tauri::command]
fn accept_save_sound(app: tauri::AppHandle, start_ms: u64, len_ms: u64) -> Result<String, String> {
    sound::accept_draft(&app, start_ms, len_ms)
}

#[tauri::command]
fn discard_save_sound() {
    sound::discard_draft();
}

#[tauri::command]
fn clear_save_sound(app: tauri::AppHandle) -> Result<(), String> {
    sound::clear_custom(&app)
}

#[tauri::command]
async fn mic_test_record(device: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || denoise::test_record(&device)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn mic_test_play(level: u32) -> Result<u64, String> {
    tokio::task::spawn_blocking(move || denoise::test_stop_and_play(level)).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn mic_test_stop() {
    denoise::test_stop_playback();
}

#[tauri::command]
fn mic_test_discard() {
    denoise::test_discard();
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(config::pick_folder)
        .await
        .map_err(|e| format!("Error interno: {e}"))?
}

// Destino de exportación: los clips editados van a su carpeta dedicada, no junto al original.
#[tauri::command]
fn edit_dest(app: tauri::AppHandle, src: String, format: String) -> String {
    let stem = std::path::Path::new(&src)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    free_path(&config::clips_edit_dir(&app), &format!("{stem}_edit"), export_extension(&format))
        .to_string_lossy()
        .into_owned()
}

// Formato elegido al exportar: MOV si se pide, MP4 en cualquier otro caso.
fn export_extension(format: &str) -> &'static str {
    if format.eq_ignore_ascii_case("mov") { "mov" } else { "mp4" }
}

// Primer nombre libre (`x.mp4`, `x_2.mp4`, …): exportar otra vez el mismo clip no debe pisar el
// export anterior.
fn free_path(dir: &std::path::Path, stem: &str, ext: &str) -> std::path::PathBuf {
    (1..1000u32)
        .map(|n| dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem}_{n}.{ext}") }))
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(format!("{stem}.{ext}")))
}

// Trae la ventana principal al frente (desde la bandeja o el atajo de abrir). Si la interfaz se
// descargó al cerrarla, se vuelve a crear.
pub(crate) fn show_main(app: &tauri::AppHandle) {
    use tauri::Manager;
    let w = match app.get_webview_window("main") {
        Some(w) => w,
        None => match create_main(app) {
            Some(w) => w,
            None => return,
        },
    };
    let _ = w.show();
    let _ = w.unminimize();
    let _ = w.set_focus();
}

// El atajo de abrir es un interruptor: si Flashback ya está delante y con el foco, lo manda a la
// bandeja; en cualquier otro caso (oculta, minimizada o detrás de otra ventana) la trae al frente.
// El clic de la bandeja y una segunda instancia siguen llamando solo a show_main.
pub(crate) fn toggle_main(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        let visible = w.is_visible().unwrap_or(false);
        let minimized = w.is_minimized().unwrap_or(false);
        if should_hide_on_open_shortcut(visible, minimized, main_is_foreground(&w)) {
            hide_to_tray(&w);
            return;
        }
    }
    show_main(app);
}

fn should_hide_on_open_shortcut(visible: bool, minimized: bool, foreground: bool) -> bool {
    visible && !minimized && foreground
}

// En Windows el foco del teclado suele estar en el hijo WebView2, no en la ventana de Tauri, así
// que is_focused() puede decir que no aunque Flashback esté delante. Se mira el proceso de la
// ventana en primer plano: si es el nuestro, el atajo debe ocultar.
fn main_is_foreground(window: &tauri::WebviewWindow) -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Ok(hwnd) = window.hwnd() {
            return hwnd_is_foreground(hwnd.0 as isize);
        }
    }
    window.is_focused().unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn hwnd_is_foreground(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, GA_ROOT,
    };
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let target = HWND(hwnd as *mut _);
        if fg == target {
            return true;
        }
        if GetAncestor(fg, GA_ROOT) == target {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        pid != 0 && pid == std::process::id()
    }
}

// Igual que el botón X: oculta la ventana, deja el replay en marcha y pide descargar la interfaz.
fn hide_to_tray(window: &tauri::WebviewWindow) {
    use tauri::Emitter;
    let _ = window.hide();
    let _ = window.emit("ui-release-request", ());
}

// La ventana no se crea desde tauri.conf.json ("create": false): con el autoarranque la app
// empieza en la bandeja sin interfaz. Nace oculta (visible: false) para no parpadear.
fn create_main(app: &tauri::AppHandle) -> Option<tauri::WebviewWindow> {
    let conf = app.config().app.windows.first()?.clone();
    let w = match tauri::WebviewWindowBuilder::from_config(app, &conf).and_then(|b| b.build()) {
        Ok(w) => w,
        Err(e) => {
            log::error!("no se pudo crear la ventana: {e}");
            return None;
        }
    };
    let _ = w.set_min_size(Some(tauri::LogicalSize { width: 1366.0, height: 768.0 }));
    let _ = w.set_size(tauri::LogicalSize { width: 1366.0, height: 768.0 });
    // Cerrar la ventana (botón X) no termina la app: la oculta y pide a la interfaz que se
    // descargue cuando pueda (ver release_ui). Salir de verdad es solo desde la bandeja.
    let handle = w.clone();
    w.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            hide_to_tray(&handle);
        }
    });
    Some(w)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    // Instancia única: si se intenta abrir una segunda, se enfoca la existente y la nueva
    // sale. Debe ir como primer plugin para cortar antes de crear ventanas.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }));
    }
    builder = builder.plugin(tauri_plugin_opener::init());
    // Store builds leave GitHub updates unregistered; Microsoft Store delivers those.
    #[cfg(not(feature = "microsoft-store"))]
    {
        builder = builder
            .plugin(tauri_plugin_updater::Builder::new().build())
            .plugin(tauri_plugin_process::init());
    }
    builder
        .setup(|app| {
            use tauri::Manager;
            if let Ok(dir) = app.path().app_log_dir() {
                logs::init(dir);
            }
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_global_shortcut::Builder::new().build())?;
            // Permitir al protocolo asset leer las carpetas de clips y capturas (pueden estar fuera
            // de app_data), o el editor no podría reproducir/leer los archivos guardados ahí.
            config::allow_asset_scopes(app.handle());
            // Rich Presence de Discord: arranca el gestor con el valor persistido (off por defecto).
            discord::init(app.handle().clone(), config::get_discord_rpc(app.handle()));
            sound::init(app.handle());
            // Temporales de compartir: se purgan en segundo plano para no retrasar el arranque.
            let share_dir = share::dir(app.handle());
            let search_icons = artwork::search_cache_dir(app.handle());
            let handle = app.handle().clone();
            let version = app.package_info().version.to_string();
            std::thread::spawn(move || {
                logs::log_system(&version);
                autostart::reconcile(&handle);
                share::cleanup(&share_dir);
                cache::prune_editor_audio(&handle, std::time::Duration::from_secs(7 * 24 * 3600));
                if let Some(dir) = search_icons {
                    artwork::prune_search_cache(&dir, std::time::Duration::from_secs(7 * 24 * 3600));
                }
            });
            // Arranque con el sistema: el instalador escribe la clave Run con `--autostart`.
            // En ese caso la app abre directamente en la bandeja (el replay se arma solo en
            // el webview oculto). En un arranque normal la ventana nace oculta (visible:false
            // para no parpadear) y aquí se muestra.
            let autostart = std::env::args().any(|a| a == "--autostart");
            #[cfg(target_os = "windows")]
            app.manage(toast::Toast::spawn());
            session::init(app.handle());
            // Sin ajustes de captura en Rust (instalación anterior) la interfaz tiene que arrancar
            // aunque sea oculta: sus ajustes están en su localStorage y los migra al montar.
            if !autostart || session::prefs().is_none() {
                let w = create_main(app.handle());
                if !autostart {
                    if let Some(w) = w {
                        let _ = w.show();
                    }
                }
            }

            // Watcher de juego en primer plano: mantiene fresco el juego rastreado para que el
            // replay pueda cambiar de objetivo al cambiar de juego (no seguir capturando el que
            // se minimizó).
            detect::spawn_watcher(app.handle().clone());
            hotkeys::spawn_poller(app.handle().clone());

            // Bandeja del sistema. Doble clic izquierdo abre la app; clic derecho abre el
            // menú con "Abrir Flashback" y "Cerrar". El replay sigue corriendo aunque la
            // ventana esté oculta (vive en hilos de Rust, no en la UI).
            use tauri::menu::{Menu, MenuItem};
            use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
            let open_i = MenuItem::with_id(app, "open", "Abrir Flashback", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Cerrar", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open_i, &quit_i])?;
            let mut tray = TrayIconBuilder::with_id("flashback")
                .tooltip("Flashback")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = event {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            github_updater_enabled,
            game_hero,
            game_icon,
            detect_game,
            get_seen_games,
            get_disabled_games,
            set_disabled_games,
            get_encoder,
            set_encoder,
            get_discord_rpc,
            set_discord_rpc,
            get_language,
            set_language,
            begin_onboarding,
            finish_onboarding,
            list_monitors,
            list_audio_inputs,
            audio_apps_supported,
            audio_sessions,
            pick_audio_app,
            audio_app_icon,
            get_autostart,
            set_autostart,
            encoder_options,
            toggle_recording,
            stop_capture,
            capture_status,
            list_clips,
            clips_dir,
            set_clips_dir,
            pick_folder,
            cache_usage,
            get_toast_prefs,
            set_toast_prefs,
            get_save_sound_name,
            test_save_sound,
            pick_save_sound,
            preview_save_sound,
            accept_save_sound,
            discard_save_sound,
            clear_save_sound,
            mic_test_record,
            mic_test_play,
            mic_test_stop,
            mic_test_discard,
            clear_cache,
            open_clips_dir,
            open_logs_dir,
            log_ui,
            edit_dest,
            prepare_clip_audio,
            load_clip_edit,
            save_clip_edit,
            clips_with_edits,
            keyframe_times,
            frame_times,
            clip_fps,
            clip_thumbnail,
            capture_frame,
            clip_filmstrip,
            export_clip,
            share_prepare,
            share_cancel,
            search_games,
            search_icon,
            set_clip_game,
            set_clip_cover,
            clear_clip_cover,
            export_cancel,
            start_file_drag,
            copy_file_to_clipboard,
            get_watermark,
            set_watermark,
            get_watermark_corner,
            set_watermark_corner,
            rename_clip,
            delete_clip,
            delete_clips,
            list_playlists,
            create_playlist,
            update_playlist,
            set_playlist_cover,
            clear_playlist_cover,
            delete_playlist,
            playlist_add_clips,
            playlist_remove_clips,
            playlist_set_clips,
            playlist_restore_clips,
            playlist_mark_seen,
            reorder_playlists,
            stop_replay,
            save_replay,
            replay_active,
            get_capture_prefs,
            set_capture_prefs,
            get_capture_monitor,
            set_capture_monitor,
            pause_hotkeys,
            hotkey_failures,
            release_ui
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_app, event| {
            // Destruir la ventana al descargar la interfaz deja la app sin ventanas, y Tauri
            // saldría. Solo sale de verdad con app.exit (menú de la bandeja), que trae código.
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = event {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    // La interfaz pinta estas carpetas (portadas y arte de juegos) con convertFileSrc: si no están en el ámbito del protocolo
    // asset, Tauri bloquea la petición y la imagen sale vacía sin ningún error visible.
    #[test]
    fn image_folders_are_in_the_asset_scope() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let scope = &conf["app"]["security"]["assetProtocol"]["scope"];
        let scope: Vec<&str> = scope.as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        for dir in ["$APPDATA/playlist-covers", "$APPDATA/clip-covers", "$APPCACHE/artwork", "$APPCACHE/artwork-search"] {
            assert!(scope.contains(&format!("{dir}/*").as_str()), "{dir} fuera del ámbito");
        }
    }

    #[test]
    fn github_updater_reads_the_latest_release_manifest() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);
        let endpoints = conf["plugins"]["updater"]["endpoints"].as_array().unwrap();
        assert_eq!(
            endpoints[0].as_str(),
            Some("https://github.com/kuzteen/Flashback/releases/latest/download/latest.json")
        );
        assert!(!conf["plugins"]["updater"]["pubkey"].as_str().unwrap().is_empty());
        // Las etiquetas publicadas son vX.Y.Z; latest.json y la app usan X.Y.Z, que el plugin compara como semver.
        let version = conf["version"].as_str().unwrap();
        assert!(
            version.split('.').count() == 3 && version.split('.').all(|p| p.chars().all(|c| c.is_ascii_digit())),
            "la versión de la app debe ser X.Y.Z para compararla con latest.json"
        );
        let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
        assert!(parts.as_slice() > [1, 32, 4].as_slice(), "la siguiente release debe quedar por encima de 1.32.4");
    }

    #[test]
    fn github_updates_follow_the_store_build_flag() {
        assert_eq!(super::github_updater_enabled(), cfg!(not(feature = "microsoft-store")));
    }

    #[test]
    fn a_repeated_export_gets_the_next_free_name() {
        let dir = std::env::temp_dir().join("flashback_free_path");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(super::free_path(&dir, "a_edit", "mp4"), dir.join("a_edit.mp4"));
        std::fs::write(dir.join("a_edit.mp4"), b"").unwrap();
        assert_eq!(super::free_path(&dir, "a_edit", "mp4"), dir.join("a_edit_2.mp4"));
        std::fs::write(dir.join("a_edit_2.mp4"), b"").unwrap();
        assert_eq!(super::free_path(&dir, "a_edit", "mp4"), dir.join("a_edit_3.mp4"));
        assert_eq!(super::free_path(&dir, "a_edit", "mov"), dir.join("a_edit.mov"));
        assert_eq!(super::export_extension("MOV"), "mov");
        assert_eq!(super::export_extension("mp4"), "mp4");
        assert_eq!(super::export_extension("avi"), "mp4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_shortcut_hides_only_when_flashback_is_in_front() {
        assert!(super::should_hide_on_open_shortcut(true, false, true));
        assert!(!super::should_hide_on_open_shortcut(false, false, false));
        assert!(!super::should_hide_on_open_shortcut(true, true, false));
        assert!(!super::should_hide_on_open_shortcut(true, false, false));
        assert!(!super::should_hide_on_open_shortcut(true, true, true));
    }
}
