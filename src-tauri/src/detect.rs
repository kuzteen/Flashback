use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::Manager;

const DETECTABLE_URL: &str = "https://discord.com/api/v9/applications/detectable";
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

// Runtimes compartidos por muchos juegos: su nombre de ejecutable no identifica nada.
const GENERIC: &[&str] = &["javaw.exe", "java.exe", "python.exe", "pythonw.exe"];

// La lista de Discord marca como lanzador el cliente de estos juegos, pero es donde se juega
// buena parte de la sesión (selección de campeón, lobby) y no un simple lanzador de terceros.
const GAME_CLIENTS: &[&str] = &["leagueclientux.exe"];
// Entradas de la lista de Discord que chocan con programas que no son juegos. The Witcher 3 REDkit
// se detecta por x64_redkit/editor.exe, y Equalizer APO tambien trae un Editor.exe.
const IGNORED_GAMES: &[&str] = &["The Witcher 3 REDkit"];

// Minecraft corre sobre Java y sus clientes (Lunar, Badlion…) ni están en la lista
// de Discord: se reconoce por la ruta del proceso, que delata el cliente usado.
const MINECRAFT_HINTS: &[&str] = &[
    "minecraft",
    "lunarclient",
    "badlion",
    "feather",
    "labymod",
    "tlauncher",
    "prismlauncher",
    "multimc",
    "modrinth",
    "salwyrr",
    "pojav",
];

#[derive(Clone)]
struct GameEntry {
    name: String,
    // Icono nativo del juego en el CDN de Discord (PNG). Sirve como imagen grande fiable en el
    // Rich Presence (Discord lo renderiza seguro, a diferencia de los .ico de SteamGridDB).
    icon_url: Option<String>,
}

type GameMap = HashMap<String, GameEntry>;

static MAP: Mutex<Option<Arc<GameMap>>> = Mutex::new(None);
// Handle para avisar al frontend cuando cambia el juego. Sin esto la UI tendría que sondear, y
// el fondo y el icono del juego tardarían en aparecer lo que quedase del intervalo.
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();
// Último juego detectado en primer plano; se mantiene mientras su proceso viva.
static CURRENT: Mutex<Option<(u32, DetectedGame)>> = Mutex::new(None);

#[derive(Clone, Serialize)]
pub struct DetectedGame {
    pub name: String,
    // AppID de Steam si lo conocemos: permite arte oficial exacto (distingue
    // remasters/secuelas que comparten nombre, p. ej. The Last of Us Part I vs II).
    pub steam_appid: Option<u32>,
    // Icono del CDN de Discord para el juego (solo los reconocidos por la lista detectable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
}

#[derive(Deserialize)]
struct Detectable {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    icon_hash: Option<String>,
    #[serde(default)]
    executables: Vec<Executable>,
}

#[derive(Deserialize)]
struct Executable {
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    is_launcher: bool,
    #[serde(default)]
    arguments: Option<String>,
}

fn basename(name: &str) -> String {
    let stripped = name.trim_start_matches('>');
    stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(stripped)
        .trim()
        .to_lowercase()
}

fn build_map(list: Vec<Detectable>) -> GameMap {
    // Un basename solo sirve si pertenece a UN único juego. Si lo comparten varios
    // (game.exe, nw.exe, anti-cheats, helpers de motor…) se descarta: marca None.
    let mut owners: HashMap<String, Option<GameEntry>> = HashMap::new();
    for game in list {
        if IGNORED_GAMES.contains(&game.name.as_str()) {
            continue;
        }
        // Icono nativo del juego en el CDN de Discord (si la entrada trae hash de icono).
        let icon_url = match (game.id.is_empty(), &game.icon_hash) {
            (false, Some(hash)) => Some(format!(
                "https://cdn.discordapp.com/app-icons/{}/{}.png",
                game.id, hash
            )),
            _ => None,
        };
        for exe in game.executables {
            let base = basename(&exe.name);
            if (exe.is_launcher && !GAME_CLIENTS.contains(&base.as_str())) || exe.arguments.is_some() {
                continue;
            }
            if !exe.os.is_empty() && exe.os != "win32" {
                continue;
            }
            if !base.ends_with(".exe") || GENERIC.contains(&base.as_str()) {
                continue;
            }
            match owners.entry(base) {
                Entry::Vacant(v) => {
                    v.insert(Some(GameEntry {
                        name: game.name.clone(),
                        icon_url: icon_url.clone(),
                    }));
                }
                Entry::Occupied(mut o) => {
                    let slot = o.get_mut();
                    if slot.as_ref().map(|e| e.name.as_str()) != Some(game.name.as_str()) {
                        *slot = None;
                    }
                }
            }
        }
    }
    owners
        .into_iter()
        .filter_map(|(base, owner)| owner.map(|entry| (base, entry)))
        .collect()
}

async fn fetch() -> Option<Vec<u8>> {
    let client = reqwest::Client::new();
    let resp = client
        .get(DETECTABLE_URL)
        .header("User-Agent", "Flashback")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.bytes().await.ok().map(|b| b.to_vec())
}

async fn load_or_fetch(app: &tauri::AppHandle) -> Option<Vec<u8>> {
    let path = app.path().app_cache_dir().ok()?.join("detectable.json");
    let fresh = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|age| age < MAX_AGE)
        .unwrap_or(false);
    if fresh {
        if let Ok(bytes) = std::fs::read(&path) {
            return Some(bytes);
        }
    }
    match fetch().await {
        Some(bytes) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, &bytes);
            Some(bytes)
        }
        None => std::fs::read(&path).ok(),
    }
}

async fn ensure_map(app: &tauri::AppHandle) -> Option<Arc<GameMap>> {
    if let Some(map) = MAP.lock().unwrap().as_ref() {
        return Some(map.clone());
    }
    let bytes = load_or_fetch(app).await?;
    let list: Vec<Detectable> = serde_json::from_slice(&bytes).ok()?;
    let map = Arc::new(build_map(list));
    *MAP.lock().unwrap() = Some(map.clone());
    Some(map)
}

#[derive(Deserialize)]
struct IconEntry {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    icon_hash: Option<String>,
    #[serde(default)]
    third_party_skus: Vec<Sku>,
}

// Option y no String: 18 entradas de la lista traen "id": null (battlenet, sobre todo), y
// #[serde(default)] solo cubre campos ausentes, no nulos explícitos. Con String, un único null
// tumba el parseo del vector entero y art_for se queda mudo para todos los juegos.
#[derive(Deserialize)]
struct Sku {
    #[serde(default)]
    distributor: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

// Lo que la lista detectable sabe del arte de un juego.
#[derive(Clone)]
pub struct ListArt {
    pub icon_url: Option<String>,
    // AppID de Steam declarado por la propia entrada. Vale más que buscar por nombre: identifica
    // la edición exacta y abre el arte oficial del CDN de Steam sin necesitar API key.
    pub steam_appid: Option<u32>,
    // SKU de la Microsoft Store: da acceso al arte oficial ancho del catálogo, sin API key.
    pub xbox_sku: Option<String>,
}

// Índice por nombre de la lista detectable completa (~24.000 juegos): el arte de cada uno y su
// nombre en minúsculas para el buscador. No sale del mapa del detector: ese está indexado por
// ejecutable y descarta entradas (lanzadores, .exe genéricos o compartidos), así que se queda en
// ~9.300 nombres y un juego puede tener icono en Discord sin estar ahí.
//
// Se construye una vez (parsear los 12 MB cuesta ~25 ms en release, ~190 en debug) y se queda en
// memoria (~3 MB): antes se volvía a parsear la lista por cada juego nuevo, y el buscador de
// "Editar clip" pide una docena de juegos nuevos en cada búsqueda.
pub struct GameIndex {
    entries: Vec<IndexEntry>,
    by_name: HashMap<String, usize>,
}

struct IndexEntry {
    name: String,
    lower: String,
    // Id de la aplicación y hash del icono en vez de la URL armada: ~60 bytes menos por juego.
    icon: Option<(String, String)>,
    steam_appid: Option<u32>,
    xbox_sku: Option<String>,
}

impl GameIndex {
    fn from_list(bytes: &[u8]) -> Option<GameIndex> {
        let list: Vec<IconEntry> = serde_json::from_slice(bytes).ok()?;
        let mut entries = Vec::with_capacity(list.len());
        let mut by_name = HashMap::with_capacity(list.len());
        for game in list {
            let lower = game.name.trim().to_lowercase();
            let sku = |store: &str| {
                game.third_party_skus
                    .iter()
                    .find(|s| s.distributor.as_deref() == Some(store))
                    .and_then(|s| s.id.clone())
            };
            let steam_appid = sku("steam").and_then(|id| id.parse::<u32>().ok());
            let xbox_sku = sku("xbox");
            let icon = match (game.id.is_empty(), game.icon_hash) {
                (false, Some(hash)) => Some((game.id, hash)),
                _ => None,
            };
            // La primera entrada con ese nombre manda, como hacía la búsqueda lineal.
            by_name.entry(lower.clone()).or_insert(entries.len());
            entries.push(IndexEntry { name: game.name, lower, icon, steam_appid, xbox_sku });
        }
        Some(GameIndex { entries, by_name })
    }

    fn art(&self, name: &str) -> Option<ListArt> {
        let e = &self.entries[*self.by_name.get(&name.trim().to_lowercase())?];
        Some(ListArt {
            icon_url: e
                .icon
                .as_ref()
                .map(|(id, hash)| format!("https://cdn.discordapp.com/app-icons/{id}/{hash}.png")),
            steam_appid: e.steam_appid,
            xbox_sku: e.xbox_sku.clone(),
        })
    }

    fn search(&self, query: &str, limit: usize) -> Vec<String> {
        rank_games(self.entries.iter().map(|e| (e.name.as_str(), e.lower.as_str())), query, limit)
    }
}

static INDEX: Mutex<Option<Arc<GameIndex>>> = Mutex::new(None);

async fn ensure_index(app: &tauri::AppHandle) -> Option<Arc<GameIndex>> {
    if let Some(index) = INDEX.lock().unwrap().as_ref() {
        return Some(index.clone());
    }
    let bytes = load_or_fetch(app).await?;
    let index = Arc::new(GameIndex::from_list(&bytes)?);
    *INDEX.lock().unwrap() = Some(index.clone());
    Some(index)
}

pub async fn art_for(app: &tauri::AppHandle, name: &str) -> Option<ListArt> {
    ensure_index(app).await?.art(name)
}

#[cfg(test)]
fn art_from_list(bytes: &[u8], name: &str) -> Option<ListArt> {
    GameIndex::from_list(bytes)?.art(name)
}

// Buscador del diálogo de editar clip: por niveles (nombre exacto, empieza por, empieza una
// palabra, lo contiene) y alfabético dentro de cada uno. La lista de Discord repite nombres
// (una entrada por ejecutable), así que se deduplica.
fn rank_games<'a>(
    names: impl Iterator<Item = (&'a str, &'a str)>,
    query: &str,
    limit: usize,
) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    let mut hits: Vec<(u8, &str, &str)> = Vec::new();
    for (name, lower) in names {
        if !seen.insert(lower) {
            continue;
        }
        let tier = if lower == q {
            0
        } else if lower.starts_with(&q) {
            1
        } else if lower.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
            2
        } else if lower.contains(&q) {
            3
        } else {
            continue;
        };
        hits.push((tier, lower, name));
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    hits.into_iter().take(limit).map(|(_, _, n)| n.to_string()).collect()
}

// Con la consulta vacía solo prepara el índice: el diálogo lo llama al abrirse para que la
// primera búsqueda no espere a parsear la lista.
pub async fn search_games(app: &tauri::AppHandle, query: &str) -> Vec<String> {
    let Some(index) = ensure_index(app).await else { return Vec::new() };
    index.search(query, 12)
}

pub async fn detect_game(app: &tauri::AppHandle) -> Option<DetectedGame> {
    let map = ensure_map(app).await?;
    let game = detect_with(&map)?;
    crate::config::record_seen_game(app, &game.name, game.steam_appid);
    Some(game)
}

// PID del juego actualmente rastreado (el de primer plano, persistido mientras viva).
// Lo usa la captura para encontrar la ventana del juego en modo Aplicación.
pub fn current_game_pid() -> Option<u32> {
    CURRENT.lock().unwrap().as_ref().map(|(pid, _)| *pid)
}

// Juego actualmente rastreado (primer plano), para el Rich Presence de Discord. Refleja la
// última detección; la UI ya sondea detect_game periódicamente, lo que lo mantiene fresco.
pub fn current_game() -> Option<DetectedGame> {
    CURRENT.lock().unwrap().as_ref().map(|(_, g)| g.clone())
}

// Refresca el juego rastreado con el mapa ya cacheado (si aún no se cargó, no hace nada). Lo usa
// el watcher para mantener current_game_pid() fresco sin depender del poll de la UI.
pub fn refresh_current() {
    let Some(map) = MAP.lock().unwrap().as_ref().cloned() else {
        return;
    };
    let before = current_game().map(|g| g.name);
    let game = detect_with(&map);
    let after = game.as_ref().map(|g| g.name.clone());
    // Solo al cambiar: el watcher pasa por aquí en cada cambio de ventana, también entre dos
    // ventanas del mismo juego o entre dos programas que no lo son.
    if before != after {
        match &after {
            Some(name) => log::info!("juego detectado: {name}"),
            None => log::info!("sin juego en primer plano"),
        }
        if let Some(app) = APP.get() {
            use tauri::Emitter;
            if let Some(g) = &game {
                crate::config::record_seen_game(app, &g.name, g.steam_appid);
            }
            let _ = app.emit("game-changed", after);
        }
        crate::session::poke();
    }
}

// Watcher ligero: mira la ventana en primer plano cada segundo y, solo cuando cambia, re-detecta el
// juego. Así un cambio de juego se nota en ~1 s (no en los 5 s del poll de la UI) y no se barren
// procesos mientras el foco no cambia. current_game_pid() queda fresco para cuando se re-arma el
// replay contra la nueva ventana.
#[cfg(target_os = "windows")]
pub fn spawn_watcher(app: tauri::AppHandle) {
    let _ = APP.set(app.clone());
    // La lista se carga aquí y no al primer detect_game de la interfaz: con la ventana cerrada
    // no hay interfaz, y sin lista el watcher no reconoce ningún juego.
    tauri::async_runtime::spawn(async move {
        if ensure_map(&app).await.is_none() {
            log::warn!("no se pudo cargar la lista de juegos detectables");
        }
        std::thread::spawn(|| {
            let mut last_fg = 0u32;
            let mut ticks = 0u32;
            loop {
                refresh_current();
                // Cada segundo solo si cambió el primer plano; cada 10 s de todos modos, por si
                // el juego se cierra sin que cambie el foco (lo que antes cubría el sondeo de la
                // interfaz).
                loop {
                    std::thread::sleep(Duration::from_millis(1000));
                    ticks += 1;
                    let fg = foreground_pid().unwrap_or(0);
                    if fg != last_fg || ticks.is_multiple_of(10) {
                        last_fg = fg;
                        break;
                    }
                }
            }
        });
    });
}

#[cfg(not(target_os = "windows"))]
pub fn spawn_watcher(_app: tauri::AppHandle) {}

#[cfg(target_os = "windows")]
fn detect_with(map: &GameMap) -> Option<DetectedGame> {
    let fg = foreground_pid();

    // Fast-path: si el primer plano sigue siendo el juego ya rastreado, lo devolvemos sin barrer
    // todos los procesos (el caso común mientras juegas). Solo se re-escanea al cambiar de ventana.
    if let Some(pid) = fg {
        if let Some((cpid, game)) = CURRENT.lock().unwrap().as_ref() {
            if *cpid == pid {
                return Some(game.clone());
            }
        }
    }

    let procs = running_processes();

    // La ventana en primer plano manda: es lo que el usuario está jugando.
    if let Some(pid) = fg {
        let base = procs.iter().find(|(p, _)| *p == pid).map(|(_, b)| b.clone());
        let path = process_path(pid);

        // 1. Juego de Steam por ruta del proceso → AppID exacto (sin ambigüedad).
        if let Some(path) = &path {
            if let Some(game) = steam_game_from_path(path) {
                *CURRENT.lock().unwrap() = Some((pid, game.clone()));
                return Some(game);
            }
        }

        if let Some(base) = &base {
            // 2. Ejecutable dedicado (lista de Discord).
            if let Some(entry) = map.get(base) {
                let game = DetectedGame {
                    name: entry.name.clone(),
                    steam_appid: None,
                    icon_url: entry.icon_url.clone(),
                };
                *CURRENT.lock().unwrap() = Some((pid, game.clone()));
                return Some(game);
            }
            // 3. Minecraft (clientes Java).
            if GENERIC.contains(&base.as_str()) {
                let is_minecraft = path.as_ref().is_some_and(|p| {
                    MINECRAFT_HINTS.iter().any(|hint| p.contains(hint))
                }) || procs.iter().any(|(p, _)| {
                    *p != pid
                        && process_path(*p).is_some_and(|p2| {
                            MINECRAFT_HINTS.iter().any(|hint| p2.contains(hint))
                        })
                }) || foreground_class()
                    .zip(foreground_title())
                    .is_some_and(|(c, t)| c == "glfw30" && t.contains("minecraft"));
                if is_minecraft {
                    let game = DetectedGame {
                        name: "Minecraft".to_string(),
                        steam_appid: None,
                        icon_url: None,
                    };
                    *CURRENT.lock().unwrap() = Some((pid, game.clone()));
                    return Some(game);
                }
            }
        }
    }

    // Si no hay juego en primer plano, mantener el último mientras su proceso viva.
    let mut current = CURRENT.lock().unwrap();
    if let Some((pid, game)) = current.as_ref() {
        if procs.iter().any(|(p, _)| p == pid) {
            return Some(game.clone());
        }
        *current = None;
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn detect_with(_map: &GameMap) -> Option<DetectedGame> {
    None
}

// Extrae appid + nombre del juego de Steam a partir de la ruta del ejecutable,
// leyendo el appmanifest de la biblioteca (`…/steamapps/common/<dir>/…`).
#[cfg(target_os = "windows")]
fn steam_game_from_path(path: &str) -> Option<DetectedGame> {
    const MARKER: &str = "/steamapps/common/";
    let idx = path.find(MARKER)?;
    let lib_root = format!("{}/steamapps", &path[..idx]);
    let installdir = path[idx + MARKER.len()..].split('/').next()?;
    if installdir.is_empty() {
        return None;
    }
    for entry in std::fs::read_dir(&lib_root).ok()?.flatten() {
        let file = entry.path();
        let is_manifest = file
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"))
            .unwrap_or(false);
        if !is_manifest {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Some(dir) = acf_value(&content, "installdir") else {
            continue;
        };
        if dir.eq_ignore_ascii_case(installdir) {
            let appid = acf_value(&content, "appid").and_then(|a| a.parse().ok())?;
            let name = acf_value(&content, "name")
                .unwrap_or(dir)
                .replace(['™', '®', '©'], "")
                .trim()
                .to_string();
            return Some(DetectedGame {
                name,
                steam_appid: Some(appid),
                icon_url: None,
            });
        }
    }
    None
}

// Valor del primer `"key"  "valor"` en un fichero ACF (KeyValues de Valve).
#[cfg(target_os = "windows")]
fn acf_value(content: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after = &content[content.find(&needle)? + needle.len()..];
    let start = after.find('"')? + 1;
    let rest = &after[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(target_os = "windows")]
fn foreground_pid() -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

#[cfg(target_os = "windows")]
fn foreground_title() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]).to_lowercase())
    }
}

#[cfg(target_os = "windows")]
fn foreground_class() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetClassNameW};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let len = GetClassNameW(hwnd, &mut buf);
        if len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]).to_lowercase())
    }
}

#[cfg(target_os = "windows")]
fn process_path(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        Some(
            String::from_utf16_lossy(&buf[..size as usize])
                .to_lowercase()
                .replace('\\', "/"),
        )
    }
}

#[cfg(target_os = "windows")]
fn running_processes() -> Vec<(u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                out.push((entry.th32ProcessID, name));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAMES: [&str; 7] = ["Overwatch 2", "VALORANT", "Valheim", "Hollow Knight", "Knights of Valor", "Overwatch 2", "Rocket League"];

    fn ranked(query: &str, limit: usize) -> Vec<String> {
        let pairs: Vec<(String, String)> = GAMES.iter().map(|n| (n.to_string(), n.to_lowercase())).collect();
        rank_games(pairs.iter().map(|(n, l)| (n.as_str(), l.as_str())), query, limit)
    }

    #[test]
    fn exact_then_prefix_then_word_then_contains() {
        let hits = ranked("val", 10);
        assert_eq!(hits, ["Valheim", "VALORANT", "Knights of Valor"]);
        assert_eq!(ranked("valorant", 10), ["VALORANT"]);
    }

    #[test]
    fn names_are_unique_and_limited() {
        assert_eq!(ranked("over", 10), ["Overwatch 2"]);
        assert_eq!(ranked("o", 2).len(), 2);
        assert!(ranked("   ", 10).is_empty());
    }

    #[test]
    fn knight_matches_the_word_before_the_middle() {
        assert_eq!(ranked("knight", 10), ["Knights of Valor", "Hollow Knight"]);
    }

    // Recorte con la forma real de la lista de Discord. La primera entrada lleva el `"id": null`
    // que trae de verdad (18 entradas lo tienen, battlenet sobre todo) y va la primera a
    // propósito: si el parseo se rompe ahí, ningún juego posterior se resuelve.
    const LIST: &str = r#"[
      {"id":"1","name":"Battlenet Game","icon_hash":"aaa",
       "third_party_skus":[{"distributor":"battlenet","id":null}]},
      {"id":"700136079562375258","name":"VALORANT","icon_hash":"11f8",
       "third_party_skus":[{"distributor":"xbox","id":"9N1NLJK9SKRN"}]},
      {"id":"1430601682257051760","name":"Dispatch","icon_hash":"5786",
       "third_party_skus":[{"distributor":"xbox","id":"9PB2"},{"distributor":"steam","id":"2592160"}]},
      {"id":"","name":"No Art","icon_hash":null,"third_party_skus":[]}
    ]"#;

    #[test]
    fn the_index_searches_every_entry_of_the_list() {
        let index = GameIndex::from_list(LIST.as_bytes()).unwrap();
        assert_eq!(index.search("dis", 10), ["Dispatch"]);
        assert_eq!(index.search("battle", 10), ["Battlenet Game"]);
        assert_eq!(index.search("art", 10), ["No Art"]);
    }

    #[test]
    fn the_index_resolves_art_by_name() {
        let index = GameIndex::from_list(LIST.as_bytes()).unwrap();
        let art = index.art("  vAlOrAnT ").expect("VALORANT resolves");
        assert_eq!(art.xbox_sku.as_deref(), Some("9N1NLJK9SKRN"));
        assert!(index.art("Half-Life 3").is_none());
    }

    #[test]
    fn a_null_sku_id_does_not_sink_the_rest_of_the_list() {
        let art = art_from_list(LIST.as_bytes(), "VALORANT").expect("VALORANT resolves");
        assert_eq!(art.xbox_sku.as_deref(), Some("9N1NLJK9SKRN"));
    }

    #[test]
    fn reads_the_discord_icon_and_the_store_skus() {
        let art = art_from_list(LIST.as_bytes(), "Dispatch").expect("Dispatch resolves");
        assert_eq!(
            art.icon_url.as_deref(),
            Some("https://cdn.discordapp.com/app-icons/1430601682257051760/5786.png")
        );
        assert_eq!(art.steam_appid, Some(2592160));
        assert_eq!(art.xbox_sku.as_deref(), Some("9PB2"));
    }

    // El nombre llega del clip o del detector y no siempre viene igual que en la lista.
    #[test]
    fn matches_the_name_ignoring_case_and_padding() {
        assert!(art_from_list(LIST.as_bytes(), "  vAlOrAnT  ").is_some());
        assert!(art_from_list(LIST.as_bytes(), "Half-Life 3").is_none());
    }

    // Una entrada sin icono no debe inventar una URL con el hash vacío: el fondo y el resto de
    // fuentes tienen que poder tomar el relevo.
    #[test]
    fn an_entry_without_icon_resolves_without_url() {
        let art = art_from_list(LIST.as_bytes(), "No Art").expect("entry resolves");
        assert!(art.icon_url.is_none());
        assert!(art.steam_appid.is_none());
        assert!(art.xbox_sku.is_none());
    }

    // Los ejecutables compartidos por varios juegos se descartan: un basename solo identifica si
    // pertenece a uno. Sin esto, cualquier cosa lanzada con game.exe se detectaría como el juego
    // que llegara primero.
    #[test]
    fn build_map_drops_executables_shared_by_several_games() {
        let list: Vec<Detectable> = serde_json::from_str(
            r#"[
              {"id":"1","name":"Alpha","executables":[{"name":"alpha.exe","os":"win32"},
                                                      {"name":"shared.exe","os":"win32"}]},
              {"id":"2","name":"Beta","executables":[{"name":"beta.exe","os":"win32"},
                                                     {"name":"shared.exe","os":"win32"}]}
            ]"#,
        )
        .expect("list parses");
        let map = build_map(list);
        assert_eq!(map.get("alpha.exe").map(|e| e.name.as_str()), Some("Alpha"));
        assert_eq!(map.get("beta.exe").map(|e| e.name.as_str()), Some("Beta"));
        assert!(!map.contains_key("shared.exe"));
    }

    #[test]
    fn the_league_client_counts_as_the_game_but_other_launchers_do_not() {
        let list: Vec<Detectable> = serde_json::from_str(
            r#"[
              {"id":"1","name":"League of Legends","executables":[
                {"name":"league of legends.exe","os":"win32"},
                {"name":"leagueclientux.exe","os":"win32","is_launcher":true}]},
              {"id":"2","name":"Alpha","executables":[
                {"name":"alpha.exe","os":"win32"},
                {"name":"alphalauncher.exe","os":"win32","is_launcher":true}]}
            ]"#,
        )
        .expect("list parses");
        let map = build_map(list);
        assert_eq!(map.get("leagueclientux.exe").map(|e| e.name.as_str()), Some("League of Legends"));
        assert_eq!(map.get("league of legends.exe").map(|e| e.name.as_str()), Some("League of Legends"));
        assert!(!map.contains_key("alphalauncher.exe"));
    }
}
