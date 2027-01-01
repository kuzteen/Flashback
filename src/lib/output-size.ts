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

// Un origen que no es 16:9 (4:3, 5:4…) se trata como estirado: al llevarlo a 16:9 también
// cuenta si el ancho de salida supera el del clip.
export function isStretchedSource(srcW: number, srcH: number): boolean {
  if (srcW <= 0 || srcH <= 0) return false;
  return Math.abs(srcW / srcH - 16 / 9) > 0.02;
}

// Ampliar: el alto de salida supera el del origen, o en un origen estirado también el ancho.
export function isUpscale(
  out: { width: number; height: number },
  srcW: number,
  srcH: number
): boolean {
  if (srcW <= 0 || srcH <= 0) return false;
  if (out.height > srcH) return true;
  return isStretchedSource(srcW, srcH) && out.width > srcW;
}
