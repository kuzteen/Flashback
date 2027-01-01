import {
  readLookPresets,
  removeLookPreset,
  renameLookPreset,
  saveLookPreset,
  writeLookPresets,
  LOOK_PRESETS_KEY,
  type LookPreset,
} from './look-presets';
import type { Look } from './look';

function storage(): Storage | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

function load(): LookPreset[] {
  const store = storage();
  const list = readLookPresets(store);
  // Los preajustes de 1.33.0 no tenían icono: al leerlos se les pone la estrella y se reescriben.
  try {
    const raw = store?.getItem(LOOK_PRESETS_KEY);
    if (raw && list.some((p, i) => {
      try {
        const item = JSON.parse(raw)[i];
        return !item || item.icon !== p.icon;
      } catch {
        return true;
      }
    })) {
      writeLookPresets(store, list);
    }
  } catch {}
  return list;
}

export const lookPresets = $state<{ list: LookPreset[] }>({ list: load() });

function persist(list: LookPreset[]) {
  lookPresets.list = list;
  writeLookPresets(storage(), list);
}

export function saveCurrentLookPreset(name: string, look: Look, icon: string): boolean {
  const next = saveLookPreset(lookPresets.list, name, look, icon);
  if (!next) return false;
  persist(next);
  return true;
}

export function renameSavedLookPreset(id: string, name: string): boolean {
  const next = renameLookPreset(lookPresets.list, id, name);
  if (!next) return false;
  persist(next);
  return true;
}

export function deleteSavedLookPreset(id: string) {
  persist(removeLookPreset(lookPresets.list, id));
}
