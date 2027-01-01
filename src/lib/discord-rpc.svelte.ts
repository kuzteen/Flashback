import { invoke } from '@tauri-apps/api/core';

// Estado compartido del Rich Presence: lo usan el botón de la barra lateral y el switch de Ajustes,
// así los dos siempre muestran lo mismo.
export const discordRpc = $state({ on: false });

let loaded = false;
export function loadDiscordRpc() {
  if (loaded) return;
  loaded = true;
  invoke<boolean>('get_discord_rpc')
    .then((v) => (discordRpc.on = v))
    .catch(() => {});
}

export function setDiscordRpc(on: boolean) {
  const prev = discordRpc.on;
  discordRpc.on = on;
  invoke('set_discord_rpc', { enabled: on }).catch(() => (discordRpc.on = prev));
}
