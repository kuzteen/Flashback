import { evenSize, type OutputFormat } from './edit-model';

export { evenSize };

// Tamaños habituales de salida. Original (sin tamaño) conserva el del clip grabado.
export const OUTPUT_SIZES: { width: number; height: number; label: string }[] = [
  { width: 3840, height: 2160, label: '3840×2160' },
  { width: 2560, height: 1440, label: '2560×1440' },
  { width: 1920, height: 1080, label: '1920×1080' },
  { width: 1280, height: 720, label: '1280×720' },
  { width: 854, height: 480, label: '854×480' }
];

export function stretchOf(format: OutputFormat): { width: number; height: number } | null {
  if (format.kind !== 'horizontal' || format.width == null || format.height == null) return null;
  return evenSize(format.width, format.height);
}

export function sameSize(
  a: { width: number; height: number } | null,
  b: { width: number; height: number } | null
): boolean {
  return !!a && !!b && a.width === b.width && a.height === b.height;
}
