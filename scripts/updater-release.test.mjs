import { readFileSync } from 'node:fs';
import assert from 'node:assert/strict';

const RELEASES_LATEST = 'https://api.github.com/repos/kuzteen/Flashback/releases/latest';
const UPDATER_MANIFEST = 'https://github.com/kuzteen/Flashback/releases/latest/download/latest.json';

function parseVersion(raw) {
  const cleaned = String(raw).trim().replace(/^v/i, '');
  const parts = cleaned.split('.').map((p) => Number(p));
  assert.equal(parts.length, 3, `expected x.y.z version, got ${raw}`);
  assert.ok(parts.every((n) => Number.isInteger(n) && n >= 0), `invalid version ${raw}`);
  return parts;
}

function compareVersions(a, b) {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i];
  }
  return 0;
}

assert.ok(compareVersions('1.32.2', '1.32.1') > 0);
assert.ok(compareVersions('v1.32.2', '1.32.2') === 0);
assert.ok(compareVersions('1.32.5', '1.32.2') > 0);
assert.ok(compareVersions('1.32.5', '1.32.4') > 0);
assert.ok(compareVersions('1.9.0', '1.10.0') < 0);

const appVersion = JSON.parse(readFileSync('package.json', 'utf8')).version;
assert.ok(compareVersions(appVersion, '1.32.4') > 0, 'next release must be above unpublished 1.32.4');

const headers = { 'User-Agent': 'Flashback-updater-test', Accept: 'application/vnd.github+json' };
const releaseRes = await fetch(RELEASES_LATEST, { headers });
assert.equal(releaseRes.ok, true, `GitHub latest release request failed: ${releaseRes.status}`);
const release = await releaseRes.json();

assert.equal(release.draft, false);
assert.equal(release.prerelease, false);
assert.match(release.tag_name, /^v\d+\.\d+\.\d+$/);

const manifestRes = await fetch(UPDATER_MANIFEST, { headers: { 'User-Agent': 'Flashback-updater-test' } });
assert.equal(manifestRes.ok, true, `latest.json download failed: ${manifestRes.status}`);
const manifest = await manifestRes.json();

const tagVersion = release.tag_name.replace(/^v/, '');
assert.equal(manifest.version, tagVersion, 'latest.json version must match the release tag without the v prefix');
assert.ok(compareVersions(manifest.version, '1.0.0') > 0);
assert.ok(
  compareVersions(appVersion, manifest.version) > 0,
  'app version must be newer than the latest GitHub release so 1.32.2 installs can update'
);

const platform = manifest.platforms?.['windows-x86_64'];
assert.ok(platform, 'latest.json must publish a windows-x86_64 platform entry');
assert.equal(typeof platform.signature, 'string');
assert.ok(platform.signature.length > 0, 'latest.json must include the installer signature');

const expectedUrl = `https://github.com/kuzteen/Flashback/releases/download/${release.tag_name}/Flashback_${tagVersion}_x64-setup.exe`;
assert.equal(platform.url, expectedUrl);

const assetNames = new Set((release.assets ?? []).map((a) => a.name));
assert.ok(assetNames.has('latest.json'), 'latest GitHub release must publish latest.json');
assert.ok(
  assetNames.has(`Flashback_${tagVersion}_x64-setup.exe`),
  'latest GitHub release must publish the NSIS installer the updater downloads'
);

const setup = (release.assets ?? []).find((a) => a.name === `Flashback_${tagVersion}_x64-setup.exe`);
assert.equal(setup.browser_download_url, expectedUrl);

console.log(`updater-release: latest ${release.tag_name} matches updater manifest`);
