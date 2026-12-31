import {
  readLookPresets,
  removeLookPreset,
  renameLookPreset,
  saveLookPreset,
  writeLookPresets,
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

export const lookPresets = $state<{ list: LookPreset[] }>({ list: readLookPresets(storage()) });

function persist(list: LookPreset[]) {
  lookPresets.list = list;
  writeLookPresets(storage(), list);
}

export function saveCurrentLookPreset(name: string, look: Look): boolean {
  const next = saveLookPreset(lookPresets.list, name, look);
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
