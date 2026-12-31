// Selección del backend de captura. El valor por defecto es WGC en todos los Windows:
// captura la ventana exacta y, donde el sistema lo permite, se oculta el borde amarillo.
// Desktop Duplication (DXGI) es una alternativa manual, pensada sobre todo para Windows 10,
// donde WGC no puede quitar el borde. DXGI no dibuja borde, pero captura el monitor: lo
// que haya encima de la ventana sale en el clip y una ventana minimizada no se puede capturar.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MethodPref {
    Wgc,
    Dxgi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Backend {
    Wgc,
    Dxgi,
}

// IsBorderRequired / GraphicsCaptureAccess.Borderless: Windows 10 2104 / Server 2022
// (build 20348) y Windows 11. Win10 22H2 se queda en 19045.
pub(super) const WGC_BORDERLESS_BUILD: u32 = 20348;

pub(super) fn parse_pref(value: &str) -> MethodPref {
    match value.trim().to_ascii_lowercase().as_str() {
        "dxgi" | "desktop duplication" | "duplication" => MethodPref::Dxgi,
        _ => MethodPref::Wgc,
    }
}

pub(super) fn wgc_borderless_supported(build: u32) -> bool {
    build >= WGC_BORDERLESS_BUILD
}

// Solo DXGI explícito cambia de backend. Auto / WGC / cualquier otro valor se quedan en WGC,
// también en Windows 10 y también en captura de ventana.
pub(super) fn resolve(pref: MethodPref) -> Backend {
    match pref {
        MethodPref::Dxgi => Backend::Dxgi,
        MethodPref::Wgc => Backend::Wgc,
    }
}

pub(super) fn os_build() -> u32 {
    use windows::Win32::System::SystemInformation::{GetVersionExW, OSVERSIONINFOW};
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    if unsafe { GetVersionExW(&mut info) }.is_ok() {
        info.dwBuildNumber
    } else {
        0
    }
}

// Recorte de la ventana sobre el monitor duplicado. Coordenadas en píxeles físicos del
// escritorio virtual. None si no hay intersección útil (fuera de ese monitor o tamaño 0).
pub(super) fn crop_on_monitor(
    client: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
) -> Option<(u32, u32, u32, u32)> {
    let left = client.0.max(monitor.0);
    let top = client.1.max(monitor.1);
    let right = client.2.min(monitor.2);
    let bottom = client.3.min(monitor.3);
    if right - left < 2 || bottom - top < 2 {
        return None;
    }
    Some((
        (left - monitor.0) as u32,
        (top - monitor.1) as u32,
        ((right - left) as u32) & !1,
        ((bottom - top) as u32) & !1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_pref_defaults_to_wgc() {
        assert_eq!(parse_pref("wgc"), MethodPref::Wgc);
        assert_eq!(parse_pref("auto"), MethodPref::Wgc);
        assert_eq!(parse_pref("Auto"), MethodPref::Wgc);
        assert_eq!(parse_pref(""), MethodPref::Wgc);
        assert_eq!(parse_pref("dxgi"), MethodPref::Dxgi);
        assert_eq!(parse_pref("unknown"), MethodPref::Wgc);
    }

    #[test]
    fn default_backend_is_always_wgc() {
        assert_eq!(resolve(MethodPref::Wgc), Backend::Wgc);
        assert_eq!(resolve(parse_pref("auto")), Backend::Wgc);
        assert_eq!(resolve(MethodPref::Dxgi), Backend::Dxgi);
    }

    #[test]
    fn borderless_wgc_starts_at_build_20348() {
        assert!(!wgc_borderless_supported(19045));
        assert!(wgc_borderless_supported(20348));
        assert!(wgc_borderless_supported(22000));
    }

    #[test]
    fn crop_intersects_the_client_rect_with_the_monitor() {
        let monitor = (0, 0, 1920, 1080);
        assert_eq!(crop_on_monitor((100, 50, 900, 650), monitor), Some((100, 50, 800, 600)));
        // Ventana a caballo entre dos monitores: solo entra la parte de este output.
        assert_eq!(crop_on_monitor((1800, 0, 2000, 200), monitor), Some((1800, 0, 120, 200)));
        assert_eq!(crop_on_monitor((1920, 0, 2100, 200), monitor), None);
        assert_eq!(crop_on_monitor((10, 10, 11, 11), monitor), None);
    }
}
