<script lang="ts">
  import LookGlyph from './LookGlyph.svelte';
  let { name, size = 16 }: { name: string; size?: number; sw?: number } = $props();
</script>

<LookGlyph {name} {size} />
