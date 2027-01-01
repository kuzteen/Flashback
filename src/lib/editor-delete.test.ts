import { describe, expect, it, vi } from 'vitest';
import { clipHasEditsToDiscard, retryDelete } from './editor-delete';

describe('clipHasEditsToDiscard', () => {
  it('avisa cuando el clip ya tenía montaje o hay cambios en esta sesión', () => {
    expect(clipHasEditsToDiscard(true, false)).toBe(true);
    expect(clipHasEditsToDiscard(false, true)).toBe(true);
    expect(clipHasEditsToDiscard(undefined, true)).toBe(true);
  });

  it('un clip intacto no menciona ediciones', () => {
    expect(clipHasEditsToDiscard(false, false)).toBe(false);
    expect(clipHasEditsToDiscard(undefined, false)).toBe(false);
  });
});

describe('retryDelete', () => {
  it('repite el borrado si el archivo sigue en uso y acaba bien', async () => {
    const run = vi
      .fn<() => Promise<void>>()
      .mockRejectedValueOnce(new Error('in use'))
      .mockRejectedValueOnce(new Error('in use'))
      .mockResolvedValueOnce();
    await retryDelete(run, 4);
    expect(run).toHaveBeenCalledTimes(3);
  });

  it('propaga el último error si no llega a soltarse', async () => {
    const run = vi.fn<() => Promise<void>>().mockRejectedValue(new Error('in use'));
    await expect(retryDelete(run, 3)).rejects.toThrow('in use');
    expect(run).toHaveBeenCalledTimes(3);
  });
});
