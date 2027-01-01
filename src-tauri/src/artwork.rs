use serde::Deserialize;
use tauri::Manager;

const API_BASE: &str = "https://www.steamgriddb.com/api/v2";

#[derive(Deserialize)]
struct SearchResp {
    data: Vec<GameHit>,
}

#[derive(Deserialize)]
struct GameHit {
    id: u32,
    name: String,
    #[serde(default)]
    types: Vec<String>,
}

#[derive(Deserialize)]
struct HeroResp {
    data: Vec<HeroAsset>,
}

#[derive(Deserialize)]
struct HeroAsset {
    url: String,
}

#[derive(Deserialize)]
struct MsProduct {
    #[serde(rename = "Product")]
    product: MsInner,
}

#[derive(Deserialize)]
struct MsInner {
    #[serde(rename = "LocalizedProperties")]
    localized: Vec<MsLocalized>,
}

#[derive(Deserialize)]
struct MsLocalized {
    #[serde(rename = "Images")]
    images: Vec<MsImage>,
}

#[derive(Deserialize)]
struct MsImage {
    #[serde(rename = "ImagePurpose")]
    purpose: String,
    #[serde(rename = "Uri")]
    uri: String,
}

#[derive(Deserialize)]
struct SteamGameResp {
    data: SteamGameData,
}

#[derive(Deserialize)]
struct SteamGameData {
    id: u32,
}

// Claves de SteamGridDB incluidas al compilar (varias separadas por comas): sin ellas, los juegos
// que no están en Steam ni en la Microsoft Store (LoL, Valorant...) se quedan sin fondo. La del
// usuario, si la hay (variable de entorno o steamgriddb.key), manda sobre estas.
const BUILT_IN_KEYS: Option<&str> = option_env!("STEAMGRIDDB_API_KEY");

fn split_keys(raw: &str) -> Vec<String> {
    raw.split(',').map(str::trim).filter(|k| !k.is_empty()).map(str::to_string).collect()
}

// Con varias claves se reparten las peticiones por turnos, para no agotar el límite de una sola.
fn pick_key(keys: &[String]) -> Option<String> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if keys.is_empty() {
        return None;
    }
    let i = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    keys.get(i % keys.len()).cloned()
}

fn api_key(app: &tauri::AppHandle) -> Option<String> {
    let own = std::env::var("STEAMGRIDDB_API_KEY").ok().map(|k| split_keys(&k)).filter(|k| !k.is_empty());
    let own = own.or_else(|| {
        let path = app.path().app_config_dir().ok()?.join("steamgriddb.key");
        Some(split_keys(&std::fs::read_to_string(path).ok()?)).filter(|k| !k.is_empty())
    });
    pick_key(&own.unwrap_or_else(|| split_keys(BUILT_IN_KEYS.unwrap_or_default())))
}

fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    s.trim_matches('-').to_string()
}

// El hash del icono va en el nombre: cuando Discord cambia el icono de un juego, la lista trae
// otro hash y se descarga el nuevo en vez de servir para siempre el que quedó en caché.
fn discord_icon_file(url: &str) -> String {
    let hash = url.rsplit('/').next().unwrap_or(url).trim_end_matches(".png");
    format!("art-discord-{hash}")
}

fn mime_of(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png"
    } else if bytes.len() > 11 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

// El arte viaja a la interfaz como ruta y no como data URL: el WebView lo carga por el
// protocolo asset con su propia caché de imágenes, sin codificar a base64 un fondo de ~1 MB ni
// mandarlo entero por IPC cada vez que se pinta.
fn cached(path: &std::path::Path) -> Option<String> {
    let len = std::fs::metadata(path).ok()?.len();
    (len > 0).then(|| path.to_string_lossy().into_owned())
}

// Si no se puede escribir en la caché, la imagen se entrega igual (como data URL) en vez de
// perderla.
fn store(path: &std::path::Path, bytes: &[u8]) -> String {
    match std::fs::write(path, bytes) {
        Ok(()) => path.to_string_lossy().into_owned(),
        Err(_) => to_data_url(bytes),
    }
}

fn to_data_url(bytes: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{};base64,{}", mime_of(bytes), b64)
}

pub async fn game_hero(
    app: &tauri::AppHandle,
    name: &str,
    steam_appid: Option<u32>,
) -> Option<String> {
    let dir = app.path().app_cache_dir().ok()?.join("artwork");
    let _ = std::fs::create_dir_all(&dir);
    let appid = steam_appid;
    // La clave de caché distingue por AppID cuando lo hay (remasters/secuelas con
    // el mismo nombre tienen AppID distinto), o por nombre cuando no es de Steam.
    let cache_key = match appid {
        Some(id) => format!("hero-steam-{id}"),
        None => format!("hero-{}", slug(name)),
    };
    let path = dir.join(&cache_key);

    // Antes de mirar la lista detectable: en acierto de caché no hace falta saber de qué tienda
    // venía el arte, y consultarla costaba una búsqueda que el fondo ya cacheado no necesita.
    if let Some(src) = cached(&path) {
        return Some(src);
    }

    // Orden: arte oficial primero (Steam y Microsoft publican una sola imagen por juego, limpia
    // y actualizada), y SteamGridDB después, que es comunidad sin señal de calidad: decenas de
    // candidatos con 0 votos entre los que no podemos elegir mejor que al azar.
    // La lista detectable se consulta aquí y no antes para no pagar su parseo en acierto de caché.
    let list_art = crate::detect::art_for(app, name).await;
    let client = http();
    let store_appid = appid.or_else(|| list_art.as_ref().and_then(|a| a.steam_appid));
    let official = match store_appid {
        Some(id) => steam_hero(client, app, id).await,
        None => None,
    };
    let official = match official {
        Some(bytes) => Some(bytes),
        None => match list_art.as_ref().and_then(|a| a.xbox_sku.as_deref()) {
            Some(sku) => ms_hero(client, sku).await,
            None => None,
        },
    };
    let bytes = match official {
        Some(bytes) => bytes,
        None => sgdb_hero(client, app, name, store_appid).await?,
    };
    if bytes.is_empty() {
        return None;
    }
    Some(store(&path, &bytes))
}

// URL PÚBLICA del icono del juego para el Rich Presence de Discord. Mismo orden de fuentes que
// game_icon, para que el RPC enseñe exactamente el mismo arte que la app: primero el icono del
// CDN de Discord y, si el juego no está en su lista, SteamGridDB pidiendo SOLO formatos web
// (png/webp, porque Discord no renderiza los .ico) y por último la portada vertical de Steam.
// Arte propio para el RPC de juegos cuyo icono de la lista de Discord se queda corto. VALORANT usa
// el de su app nueva de Riot en Discord (el marco rojo que enseña dentro de partida), no el logo
// plano de la lista.
const RPC_ART_OVERRIDES: &[(&str, &str)] = &[(
    "valorant",
    "https://cdn.discordapp.com/app-assets/1443350165678198935/1514484181319811163.png",
)];

pub fn rpc_art_override(name: &str) -> Option<&'static str> {
    RPC_ART_OVERRIDES
        .iter()
        .find(|(game, _)| name.trim().eq_ignore_ascii_case(game))
        .map(|(_, url)| *url)
}
pub async fn game_art_url(
    app: &tauri::AppHandle,
    name: &str,
    steam_appid: Option<u32>,
) -> Option<String> {
    if let Some(url) = rpc_art_override(name) {
        return Some(url.to_string());
    }
    // Sin descargar nada: el RPC solo necesita una URL pública, y esta ya lo es.
    let list_art = crate::detect::art_for(app, name).await;
    if let Some(url) = list_art.as_ref().and_then(|a| a.icon_url.clone()) {
        return Some(url);
    }
    let steam_appid = steam_appid.or_else(|| list_art.and_then(|a| a.steam_appid));
    let client = http();
    if let Some(key) = api_key(app) {
        let game_id = match steam_appid {
            Some(id) => sgdb_by_steam(client, &key, id).await,
            None => search_game(client, &key, name).await,
        };
        if let Some(gid) = game_id {
            let url = format!(
                "{API_BASE}/icons/game/{gid}?mimes=image/png,image/webp&nsfw=false&humor=false"
            );
            if let Ok(resp) = client.get(url).bearer_auth(&key).send().await {
                if resp.status().is_success() {
                    if let Ok(parsed) = resp.json::<HeroResp>().await {
                        if let Some(u) = parsed.data.into_iter().next().map(|a| a.url) {
                            return Some(u);
                        }
                    }
                }
            }
        }
    }
    steam_appid.map(|id| {
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{id}/library_600x900.jpg")
    })
}

async fn steam_hero(client: &reqwest::Client, app: &tauri::AppHandle, appid: u32) -> Option<Vec<u8>> {
    // library_hero primero: es el fondo oficial de la biblioteca de Steam (1920x620, sin logo y
    // actualizado por la editora en cada update grande), o sea exactamente el formato que
    // pintamos. header.jpg queda de último recurso: es el capsule de tienda de 460x215 con el
    // logo incrustado y, estirado a lo ancho, se ve fatal.
    let candidates = [
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_hero.jpg"),
        format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/header.jpg"),
    ];
    for url in &candidates {
        if let Ok(resp) = client.get(url).send().await {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    if !bytes.is_empty() {
                        return Some(bytes.to_vec());
                    }
                }
            }
        }
    }
    // Fallback: SteamGridDB por AppID (juego exacto, sin ambigüedad de nombre).
    let key = api_key(app)?;
    let game_id = sgdb_by_steam(client, &key, appid).await?;
    let hero_url = first_hero(client, &key, game_id).await?;
    download(client, &hero_url).await
}

// Arte oficial ancho del catálogo de la Microsoft Store. No necesita API key, es una imagen
// canónica por juego (frente a las decenas sin votar de SteamGridDB) y el CDN admite el recorte
// en la propia URL, así que se descarga ya al tamaño que se pinta en vez de un 4K entero.
// Se pide SuperHeroArt y no TitledHeroArt a propósito: el segundo trae el logo incrustado.
const MS_CATALOG: &str = "https://displaycatalog.mp.microsoft.com/v7.0/products";

async fn ms_hero(client: &reqwest::Client, sku: &str) -> Option<Vec<u8>> {
    // market/languages fijos: el catálogo localiza el arte por región y no queremos que el
    // fondo cambie según dónde esté el usuario.
    let url = format!("{MS_CATALOG}/{sku}?market=US&languages=en-us&MS-CV=x");
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: MsProduct = resp.json().await.ok()?;
    let uri = parsed
        .product
        .localized
        .into_iter()
        .flat_map(|l| l.images)
        .find(|i| i.purpose == "SuperHeroArt")
        .map(|i| i.uri)?;
    let uri = uri.strip_prefix("//").map(|u| format!("https://{u}")).unwrap_or(uri);
    download(client, &format!("{uri}?w=1920&h=620&format=jpg&q=85&mode=crop")).await
}

async fn sgdb_hero(
    client: &reqwest::Client,
    app: &tauri::AppHandle,
    name: &str,
    appid: Option<u32>,
) -> Option<Vec<u8>> {
    let key = api_key(app)?;
    // Con AppID la búsqueda es exacta; sin él hay que ir por nombre.
    let game_id = match appid {
        Some(id) => sgdb_by_steam(client, &key, id).await?,
        None => search_game(client, &key, name).await?,
    };
    let hero_url = first_hero(client, &key, game_id).await?;
    download(client, &hero_url).await
}

// Un cliente para toda la app: reutiliza las conexiones (y su TLS) con los CDN en vez de negociar
// una nueva por imagen, que es lo que más tardaba al cargar varios iconos seguidos.
fn http() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

async fn download(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let bytes = client.get(url).send().await.ok()?.bytes().await.ok()?.to_vec();
    (!bytes.is_empty()).then_some(bytes)
}

async fn sgdb_by_steam(client: &reqwest::Client, key: &str, appid: u32) -> Option<u32> {
    let url = format!("{API_BASE}/games/steam/{appid}");
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: SteamGameResp = resp.json().await.ok()?;
    Some(parsed.data.id)
}

async fn search_game(client: &reqwest::Client, key: &str, name: &str) -> Option<u32> {
    let url = format!("{API_BASE}/search/autocomplete/{}", urlencoding::encode(name));
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: SearchResp = resp.json().await.ok()?;
    pick_game(&parsed.data, name)
}

fn pick_game(data: &[GameHit], name: &str) -> Option<u32> {
    let lower = name.to_lowercase();
    // Entre entradas con el mismo nombre (p. ej. God of War 2005 vs 2018) preferir la
    // versión de PC: la que tiene plataforma (Steam u otra), no la de consola.
    let best_exact = data
        .iter()
        .filter(|g| g.name.to_lowercase() == lower)
        .max_by_key(|g| {
            let steam = g.types.iter().any(|t| t == "steam");
            (steam, !g.types.is_empty())
        });
    best_exact.or_else(|| data.first()).map(|g| g.id)
}

// Sin filtrar por dimensiones: se probó preferir 3840x1240 y salió mal. La resolución no mide
// lo bien que un arte representa al juego (en The Last of Us Part II el 4K es un pasillo oscuro
// sin personajes, y el primero de la lista es una escena reconocible), y los votos de la API son
// 0 en todos, así que no hay señal que explotar. Se respeta el orden que devuelve SteamGridDB.
async fn first_hero(client: &reqwest::Client, key: &str, game_id: u32) -> Option<String> {
    let url = format!("{API_BASE}/heroes/game/{game_id}?nsfw=false&humor=false");
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: HeroResp = resp.json().await.ok()?;
    parsed.data.into_iter().next().map(|a| a.url)
}

async fn first_icon(client: &reqwest::Client, key: &str, game_id: u32) -> Option<String> {
    let url = format!("{API_BASE}/icons/game/{game_id}?nsfw=false&humor=false");
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: HeroResp = resp.json().await.ok()?;
    parsed.data.into_iter().next().map(|a| a.url)
}

// Respaldo cuando el juego no tiene icon en SteamGridDB: el grid cuadrado es arte a sangre y
// encaja en un hueco cuadrado, aunque no sea un icono propiamente dicho.
async fn first_square(client: &reqwest::Client, key: &str, game_id: u32) -> Option<String> {
    let url =
        format!("{API_BASE}/grids/game/{game_id}?dimensions=512x512&types=static&nsfw=false&humor=false");
    let resp = client.get(url).bearer_auth(key).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let parsed: HeroResp = resp.json().await.ok()?;
    parsed.data.into_iter().next().map(|a| a.url)
}

async fn best_art(client: &reqwest::Client, key: &str, game_id: u32) -> Option<String> {
    match first_icon(client, key, game_id).await {
        Some(url) => Some(url),
        None => first_square(client, key, game_id).await,
    }
}

pub async fn game_icon(
    app: &tauri::AppHandle,
    name: &str,
    steam_appid: Option<u32>,
) -> Option<String> {
    let dir = app.path().app_cache_dir().ok()?.join("artwork");
    let _ = std::fs::create_dir_all(&dir);

    let client = http();
    // Discord primero: su lista detectable ya está cacheada para el detector de juegos, así que
    // sale gratis, y su arte es homogéneo entre juegos. SteamGridDB queda de respaldo.
    // Se consulta antes que la caché porque el icono de Discord se cachea por su hash.
    let list_art = crate::detect::art_for(app, name).await;
    if let Some(url) = list_art.as_ref().and_then(|a| a.icon_url.as_deref()) {
        let path = dir.join(discord_icon_file(url));
        if let Some(src) = cached(&path) {
            return Some(src);
        }
        // 256 px: el original del CDN puede ser de 1024 y esto viaja al frontend como data URL
        // para verse a 30. El Rich Presence sigue usando la URL sin recortar.
        if let Some(bytes) = download(client, &format!("{url}?size=256")).await {
            if !bytes.is_empty() {
                return Some(store(&path, &bytes));
            }
        }
    }

    // El prefijo acompaña al orden de fuentes: al cambiarlo, el arte ya cacheado con el orden
    // anterior deja de usarse en vez de quedarse pegado para siempre.
    let cache_key = match steam_appid {
        Some(id) => format!("art-steam-{id}"),
        None => format!("art-{}", slug(name)),
    };
    let path = dir.join(&cache_key);
    if let Some(src) = cached(&path) {
        return Some(src);
    }
    // El AppID de la lista también sirve aquí: con él el respaldo va por búsqueda exacta en vez
    // de por nombre, que es lo que confunde remasters y secuelas.
    let appid = steam_appid.or_else(|| list_art.and_then(|a| a.steam_appid));
    let bytes = match appid {
        Some(id) => steam_icon(client, app, id).await?,
        None => name_icon(client, app, name).await?,
    };
    if bytes.is_empty() {
        return None;
    }
    Some(store(&path, &bytes))
}

async fn steam_icon(client: &reqwest::Client, app: &tauri::AppHandle, appid: u32) -> Option<Vec<u8>> {
    // SteamGridDB primero si hay API key: iconos cuadrados reales.
    if let Some(key) = api_key(app) {
        if let Some(game_id) = sgdb_by_steam(client, &key, appid).await {
            if let Some(art_url) = best_art(client, &key, game_id).await {
                if let Some(bytes) = download(client, &art_url).await {
                    return Some(bytes);
                }
            }
        }
    }
    // Fallback sin API key: portada vertical del CDN de Steam (600×900), se recorta a cuadrado en CSS.
    let cdn_url = format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{appid}/library_600x900.jpg");
    download(client, &cdn_url).await
}

async fn name_icon(client: &reqwest::Client, app: &tauri::AppHandle, name: &str) -> Option<Vec<u8>> {
    let key = api_key(app)?;
    let game_id = search_game(client, &key, name).await?;
    let art_url = best_art(client, &key, game_id).await?;
    download(client, &art_url).await
}

// Iconos del buscador de "Editar clip": solo el de Discord a 64 px (se ven a 20) y en su propia
// carpeta. Nada de Steam ni SteamGridDB, que son las descargas pesadas: aquí se muestran docenas
// de juegos que casi nunca se eligen. El que se elige lo pide luego la tarjeta con game_icon y
// entra en la caché normal; los demás caducan (ver prune_search_cache).
pub async fn search_icon(app: &tauri::AppHandle, name: &str) -> Option<String> {
    let cache = app.path().app_cache_dir().ok()?;
    let art = crate::detect::art_for(app, name).await;
    let Some(url) = art.and_then(|a| a.icon_url) else {
        return cached(&cache.join("artwork").join(format!("art-{}", slug(name))));
    };
    let file = discord_icon_file(&url);
    if let Some(src) = cached(&cache.join("artwork").join(&file)) {
        return Some(src);
    }
    let dir = search_cache_dir(app)?;
    let path = dir.join(&file);
    if let Some(src) = cached(&path) {
        return Some(src);
    }
    let bytes = download(http(), &format!("{url}?size=64")).await?;
    if bytes.is_empty() {
        return None;
    }
    let _ = std::fs::create_dir_all(&dir);
    Some(store(&path, &bytes))
}

pub fn search_cache_dir(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    Some(app.path().app_cache_dir().ok()?.join("artwork-search"))
}

pub fn prune_search_cache(dir: &std::path::Path, max_age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > max_age);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod search_cache_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn valorant_uses_the_new_riot_presence_art() {
        assert!(rpc_art_override("VALORANT").unwrap().contains("1514484181319811163"));
        assert!(rpc_art_override("Counter-Strike 2").is_none());
    }

    #[test]
    fn a_new_discord_icon_hash_gets_a_new_cache_file() {
        let old = discord_icon_file("https://cdn.discordapp.com/app-icons/700/11f8.png");
        let new = discord_icon_file("https://cdn.discordapp.com/app-icons/700/e55f.png");
        assert_eq!(old, "art-discord-11f8");
        assert_ne!(old, new);
    }

    #[test]
    fn several_keys_are_split_and_taken_in_turns() {
        let keys = split_keys(" aaa, bbb ,,ccc\n");
        assert_eq!(keys, ["aaa", "bbb", "ccc"]);
        let picked: Vec<_> = (0..6).filter_map(|_| pick_key(&keys)).collect();
        assert_eq!(picked.len(), 6);
        assert!(keys.iter().all(|k| picked.contains(k)));
        assert!(split_keys("  ").is_empty());
        assert_eq!(pick_key(&[]), None);
    }

    #[test]
    fn cached_art_is_served_by_path() {
        let dir = std::env::temp_dir().join(format!("fb_art_path_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("art-x");
        assert_eq!(cached(&file), None);
        std::fs::write(&file, b"").unwrap();
        assert_eq!(cached(&file), None, "un archivo vacío no cuenta");
        let stored = store(&file, b"png");
        assert_eq!(stored, file.to_string_lossy());
        assert_eq!(cached(&file).as_deref(), Some(stored.as_str()));
        let unwritable = dir.join("no-existe").join("art-y");
        assert!(store(&unwritable, b"png").starts_with("data:"), "sin disco, data URL");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_search_icons_are_pruned_and_recent_ones_kept() {
        let dir = std::env::temp_dir().join(format!("fb_search_icons_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("viejo");
        let new = dir.join("nuevo");
        std::fs::write(&old, b"x").unwrap();
        std::fs::write(&new, b"x").unwrap();
        let week_ago = SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(week_ago).unwrap();
        prune_search_cache(&dir, Duration::from_secs(7 * 24 * 3600));
        let (old_left, new_left) = (old.exists(), new.exists());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!old_left, "el icono de hace 8 días se borra");
        assert!(new_left, "el reciente se queda");
    }
}
