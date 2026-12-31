import { t } from './i18n.svelte';
import { pushCapturePrefs } from './capture-prefs';

// Se leen del localStorage solo para migrar a Rust la primera vez (ver capture-prefs.ts).

const FPS_KEY = 'flashback.capture.fps';
const QUALITY_KEY = 'flashback.capture.quality';
const RESOLUTION_KEY = 'flashback.capture.resolution';
const MIC_KEY = 'flashback.capture.mic';
const MIC_DEVICE_KEY = 'flashback.capture.micDevice';

export const FPS_OPTIONS = [20, 30, 60, 120, 240];

export type QualityKey = 'low' | 'normal' | 'high' | 'veryhigh' | 'ultra';

export type CaptureMethod = 'wgc' | 'dxgi';
export const CAPTURE_METHOD_OPTIONS: CaptureMethod[] = ['wgc', 'dxgi'];

export type AudioMode = 'all' | 'game' | 'apps';
export type AudioApp = { exe: string; name: string; path: string };

// Igual que preset_apps() del backend.
export const PRESET_APPS: AudioApp[] = [
  { exe: 'Discord.exe', name: 'Discord', path: '' },
  { exe: 'Spotify.exe', name: 'Spotify', path: '' }
];

// Escalera de calidad (1080p60): Bajo ≈ 8, Medio ≈ 12, Alto ≈ 20, Muy alto ≈ 30, Ultra ≈ 50 Mbps.
// El bitrate real lo calcula el backend (ancho·alto·fps·factor), así escala con la resolución y los fps.
export const QUALITY_OPTIONS: { key: QualityKey }[] = [
  { key: 'low' },
  { key: 'normal' },
  { key: 'high' },
  { key: 'veryhigh' },
  { key: 'ultra' }
];

// Alto objetivo del clip. El backend captura a nativo y escala a este alto (manteniendo
// el aspecto), sin superar la resolución nativa. Se envía como número al backend.
export const RES_OPTIONS: { height: number; label: string }[] = [
  { height: 480, label: '480p' },
  { height: 720, label: '720p' },
  { height: 1080, label: '1080p' },
  { height: 1440, label: '1440p' },
  { height: 2160, label: '2160p' }
];

function loadFps(): number {
  if (typeof localStorage === 'undefined') return 60;
  const n = Number(localStorage.getItem(FPS_KEY));
  return FPS_OPTIONS.includes(n) ? n : 60;
}

function loadQuality(): QualityKey {
  if (typeof localStorage === 'undefined') return 'high';
  const q = localStorage.getItem(QUALITY_KEY);
  return QUALITY_OPTIONS.some((o) => o.key === q) ? (q as QualityKey) : 'high';
}

function loadResolution(): number {
  if (typeof localStorage === 'undefined') return 1080;
  const n = Number(localStorage.getItem(RESOLUTION_KEY));
  return RES_OPTIONS.some((o) => o.height === n) ? n : 1080;
}

function loadMic(): boolean {
  if (typeof localStorage === 'undefined') return true;
  const v = localStorage.getItem(MIC_KEY);
  return v === null ? true : v === '1';
}

function loadMicDevice(): string {
  if (typeof localStorage === 'undefined') return '';
  return localStorage.getItem(MIC_DEVICE_KEY) ?? '';
}

// Config de captura compartida por la barra superior y los ajustes. Alimenta el backend
// al iniciar grabación/replay (fps + calidad + resolución + micrófono).
export const captureConfig = $state<{
  fps: number;
  quality: QualityKey;
  resolution: number;
  audioMode: AudioMode;
  audioApps: AudioApp[];
  mic: boolean;
  micDevice: string;
  noiseSuppression: boolean;
  noiseLevel: number;
  captureMethod: CaptureMethod;
}>({
  fps: loadFps(),
  quality: loadQuality(),
  resolution: loadResolution(),
  audioMode: 'all',
  audioApps: [],
  mic: loadMic(),
  micDevice: loadMicDevice(),
  noiseSuppression: true,
  noiseLevel: 50,
  captureMethod: 'wgc'
});

export function qualityLabel(key: QualityKey): string {
  return t(`quality.${key}`);
}

export function resolutionLabel(height: number): string {
  return RES_OPTIONS.find((o) => o.height === height)?.label ?? `${height}p`;
}

// Bits por píxel y frame de cada calidad. Debe coincidir con bitrate_factor() del backend.
export function qualityFactor(quality: QualityKey): number {
  switch (quality) {
    case 'low':
      return 0.06;
    case 'normal':
      return 0.1;
    case 'veryhigh':
      return 0.24;
    case 'ultra':
      return 0.4;
    default:
      return 0.16; // high (Alto)
  }
}

// Réplica de effective_fps() y MAX_BITRATE del backend: por encima de 60 FPS el bitrate
// crece con la raíz y nunca pasa de 150 Mbps.
const MAX_BITRATE = 150_000_000;

function effectiveFps(fps: number): number {
  return fps <= 60 ? fps : 60 * Math.sqrt(fps / 60);
}

// Estima el bitrate de vídeo (bps) replicando la fórmula del backend
// (ancho·alto·fps efectivos·factor, entre 1 y 150 Mbps). Asume 16:9 sobre el alto objetivo:
// suficiente para una estimación de tamaño en la barra sin conocer el aspecto real de la pantalla.
function videoBitrate(quality: QualityKey, height: number, fps: number): number {
  const width = Math.round((height * 16) / 9 / 2) * 2;
  const bps = width * height * effectiveFps(fps) * qualityFactor(quality);
  return Math.min(Math.max(bps, 1_000_000), MAX_BITRATE);
}

// Tamaño aproximado de un clip de `seconds` con los ajustes dados (vídeo + una pista de audio).
export function estimatedClipSize(
  seconds: number,
  quality: QualityKey,
  height: number,
  fps: number
): string {
  const bps = videoBitrate(quality, height, fps) + 128_000;
  const mb = ((bps / 8) * seconds) / 1_000_000;
  if (mb >= 1000) return `${(mb / 1000).toFixed(mb >= 10_000 ? 0 : 1)} GB`;
  return `${Math.round(mb)} MB`;
}

export function setFps(fps: number) {
  captureConfig.fps = fps;
  pushCapturePrefs();
}

export function setQuality(quality: QualityKey) {
  captureConfig.quality = quality;
  pushCapturePrefs();
}

export function setResolution(height: number) {
  captureConfig.resolution = height;
  pushCapturePrefs();
}

export function setAudioMode(mode: AudioMode) {
  captureConfig.audioMode = mode;
  pushCapturePrefs();
}

export function addAudioApp(app: AudioApp) {
  const exe = app.exe.toLowerCase();
  if (captureConfig.audioApps.some((a) => a.exe.toLowerCase() === exe)) return;
  captureConfig.audioApps = [...captureConfig.audioApps, app];
  pushCapturePrefs();
}

export function removeAudioApp(exe: string) {
  captureConfig.audioApps = captureConfig.audioApps.filter((a) => a.exe !== exe);
  pushCapturePrefs();
}

export function setMic(enabled: boolean) {
  captureConfig.mic = enabled;
  pushCapturePrefs();
}

export function setMicDevice(id: string) {
  captureConfig.micDevice = id;
  pushCapturePrefs();
}

export function setNoiseSuppression(enabled: boolean) {
  captureConfig.noiseSuppression = enabled;
  pushCapturePrefs();
}

export function setNoiseLevel(level: number) {
  captureConfig.noiseLevel = level;
  pushCapturePrefs();
}

export function setCaptureMethod(method: CaptureMethod) {
  captureConfig.captureMethod = method;
  pushCapturePrefs();
}
