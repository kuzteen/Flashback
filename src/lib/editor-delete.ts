// El editor suelta el vídeo y el audio antes de borrar: en Windows el WebView deja el archivo
// abierto un instante después de desmontar el elemento, y la papelera fallaría con el clip en uso.

export function clipHasEditsToDiscard(edited: boolean | undefined, canUndo: boolean): boolean {
  return !!edited || canUndo;
}

export function waitForMediaRelease(ms = 50): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function retryDelete(run: () => Promise<void>, attempts = 6): Promise<void> {
  let last: unknown;
  for (let i = 0; i < attempts; i++) {
    try {
      await run();
      return;
    } catch (err) {
      last = err;
      if (i === attempts - 1) break;
      await waitForMediaRelease(40 * (i + 1));
    }
  }
  throw last;
}
