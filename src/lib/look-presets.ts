// Preajustes de los ajustes de imagen del editor. Son preferencia de quien edita, no del clip:
// se guardan en este equipo y se aplican a cualquier montaje.

import { readLook, type Look } from './look';

export const LOOK_PRESETS_KEY = 'flashback.editor.lookPresets';
export const PRESET_NAME_MAX = 40;
export const DEFAULT_PRESET_ICON = 'star';

export const PRESET_ICONS = [
  'sun',
  'sunrise',
  'sunset',
  'moon',
  'bulb',
  'bolt',
  'cloud',
  'snowflake',
  'flame',
  'droplet',
  'mountain',
  'trees',
  'leaf',
  'flower',
  'beach',
  'building',
  'user',
  'users',
  'paw',
  'car',
  'tools-kitchen-2',
  'camera',
  'movie',
  'palette',
  'contrast',
  'sparkles',
  'diamond',
  'star',
  'heart',
  'bookmark',
] as const;

export type PresetIcon = (typeof PRESET_ICONS)[number];

export type LookPreset = {
  id: string;
  name: string;
  look: Look;
  icon: PresetIcon;
};

const LOOK_KEYS: (keyof Look)[] = ['brightness', 'contrast', 'saturation', 'temperature', 'sharpness'];
const ICON_SET = new Set<string>(PRESET_ICONS);

export function normalizePresetName(name: unknown): string | null {
  if (typeof name !== 'string') return null;
  const trimmed = name.trim().replace(/\s+/g, ' ');
  if (!trimmed) return null;
  return trimmed.slice(0, PRESET_NAME_MAX);
}

export function readPresetIcon(icon: unknown): PresetIcon {
  return typeof icon === 'string' && ICON_SET.has(icon) ? (icon as PresetIcon) : DEFAULT_PRESET_ICON;
}

export function sameLook(a: Look, b: Look): boolean {
  return LOOK_KEYS.every((k) => Math.round(a[k] * 100) === Math.round(b[k] * 100));
}

export function parseLookPresets(raw: unknown): LookPreset[] {
  if (!Array.isArray(raw)) return [];
  const out: LookPreset[] = [];
  const ids = new Set<string>();
  const names = new Set<string>();
  for (const item of raw) {
    if (!item || typeof item !== 'object') continue;
    const rec = item as { id?: unknown; name?: unknown; look?: unknown; icon?: unknown };
    const id = typeof rec.id === 'string' && rec.id.trim() ? rec.id.trim() : null;
    const name = normalizePresetName(rec.name);
    if (!id || !name || ids.has(id) || names.has(name.toLowerCase())) continue;
    ids.add(id);
    names.add(name.toLowerCase());
    out.push({ id, name, look: readLook(rec.look as Partial<Look> | null), icon: readPresetIcon(rec.icon) });
  }
  return out;
}

export function readLookPresets(storage: Pick<Storage, 'getItem'> | null | undefined): LookPreset[] {
  if (!storage) return [];
  try {
    return parseLookPresets(JSON.parse(storage.getItem(LOOK_PRESETS_KEY) ?? '[]'));
  } catch {
    return [];
  }
}

export function writeLookPresets(
  storage: Pick<Storage, 'setItem'> | null | undefined,
  presets: LookPreset[],
): void {
  if (!storage) return;
  try {
    storage.setItem(LOOK_PRESETS_KEY, JSON.stringify(presets));
  } catch {}
}

export function nextPresetName(list: LookPreset[], label: (n: number) => string): string {
  const taken = new Set(list.map((p) => p.name.toLowerCase()));
  let n = list.length + 1;
  let name = label(n);
  while (taken.has(name.toLowerCase())) {
    n += 1;
    name = label(n);
  }
  return name;
}

// Cuántos iconos caben en la fila antes del botón que abre la lista completa.
export function fittingPresetCount(rowWidth: number, button = 36, gap = 8, chevron = 36): number {
  if (!(rowWidth > 0) || rowWidth <= chevron) return 0;
  const avail = rowWidth - chevron - gap;
  return Math.max(0, Math.floor((avail + gap) / (button + gap)));
}

function newId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  return `p-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

// Si el nombre ya existe, se actualizan los valores y el icono de ese preajuste en vez de duplicarlo.
export function saveLookPreset(
  list: LookPreset[],
  name: string,
  look: Look,
  icon: unknown = DEFAULT_PRESET_ICON,
  id = newId(),
): LookPreset[] | null {
  const clean = normalizePresetName(name);
  if (!clean) return null;
  const nextLook = readLook(look);
  const nextIcon = readPresetIcon(icon);
  const i = list.findIndex((p) => p.name.toLowerCase() === clean.toLowerCase());
  if (i >= 0) {
    const copy = list.slice();
    copy[i] = { ...copy[i], name: clean, look: nextLook, icon: nextIcon };
    return copy;
  }
  return [...list, { id, name: clean, look: nextLook, icon: nextIcon }];
}

export function renameLookPreset(list: LookPreset[], id: string, name: string): LookPreset[] | null {
  const clean = normalizePresetName(name);
  if (!clean) return null;
  const i = list.findIndex((p) => p.id === id);
  if (i < 0) return null;
  if (list.some((p) => p.id !== id && p.name.toLowerCase() === clean.toLowerCase())) return null;
  if (list[i].name === clean) return list;
  const copy = list.slice();
  copy[i] = { ...copy[i], name: clean };
  return copy;
}

export function removeLookPreset(list: LookPreset[], id: string): LookPreset[] {
  return list.filter((p) => p.id !== id);
}
