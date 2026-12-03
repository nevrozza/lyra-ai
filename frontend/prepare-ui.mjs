import { createHash } from 'node:crypto';
import { existsSync, lstatSync, readFileSync, readdirSync, writeFileSync, rmSync, renameSync, realpathSync } from 'node:fs';
import { join, relative, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';

const root = dirname(fileURLToPath(import.meta.url));
const dist = join(root, 'dist');
const stamp = join(dist, '.lyra-build.json');
const dependencyStamp = join(root, 'node_modules', '.lyra-deps');
const lock = join(root, 'package-lock.json');

export function supportedNode(version) {
  const [major, minor] = version.split('.').map(Number);
  return major === 20 && minor >= 19 || major === 22 && minor >= 12 || major > 22;
}
function files(directory) {
  return readdirSync(directory).sort().flatMap(name => {
    const path = join(directory, name);
    const stat = lstatSync(path);
    if (stat.isSymbolicLink()) throw new Error('Unexpected symlink: ' + path);
    if (stat.isDirectory()) return files(path);
    if (!stat.isFile()) throw new Error('Unexpected file type: ' + path);
    return [path];
  });
}
function digest(paths, prefix = '') {
  const hash = createHash('sha256').update(prefix);
  for (const path of paths) {
    hash.update(JSON.stringify(relative(root, path).replaceAll('\\', '/')));
    const bytes = readFileSync(path);
    hash.update(String(bytes.length) + ':').update(bytes);
  }
  return hash.digest('hex');
}
function readStamp(path) {
  try { return JSON.parse(readFileSync(path, 'utf8')); } catch { return undefined; }
}
function atomicStamp(path, value) {
  const pending = path + '.pending';
  writeFileSync(pending, JSON.stringify(value) + '\n');
  renameSync(pending, path);
}
export function htmlAssets(html) {
  return [...html.matchAll(/\b(?:src|href)=(["'])(\/ui-assets\/[A-Za-z0-9._-]+)\1/g)].map(match=>match[2]);
}
function outputDigest() {
  const assetPaths = files(join(dist, 'ui-assets'));
  const names = new Set(assetPaths.map(path => '/ui-assets/' + relative(join(dist,'ui-assets'),path).replaceAll('\\','/')));
  if (assetPaths.some(path => !/\.(?:js|css|svg|woff2|png|webp)$/.test(path))) throw new Error('Unexpected output asset type');
  const pages = ['index.html','client.html'].map(name=>join(dist,name));
  for (const page of pages) {
    const html = readFileSync(page,'utf8');
    const refs = htmlAssets(html);
    if (!refs.some(ref=>ref.endsWith('.js')) || refs.some(ref=>!names.has(ref)))
      throw new Error('Incomplete production HTML: '+page);
  }
  if (!readFileSync(pages[0],'utf8').includes('__LYRA_UI_REVISION__')) throw new Error('Missing dashboard revision marker');
  return digest([...pages,...assetPaths]);
}
function npm(args) {
  const cli = process.env.npm_execpath;
  if (!cli || !existsSync(cli)) throw new Error('Run this helper using npm run prepare:ui');
  const child = spawnSync(process.execPath,[cli,...args],{cwd:root,stdio:'inherit'});
  if (child.error) throw child.error;
  if (child.status !== 0) throw new Error('npm '+args.join(' ')+' failed: '+(child.status??child.signal));
}
function prepare() {
  if (!supportedNode(process.versions.node)) throw new Error('Node.js 20.19+ or 22.12+ is required (LTS recommended).');
  if (!existsSync(lock)) throw new Error('Missing frontend/package-lock.json. In development, generate and review it with npm install --package-lock-only; commit it before release. Refusing an unlocked automatic install.');
  const environment = [process.versions.node,process.platform,process.arch].join(':');
  const depHash = digest([join(root,'package.json'),lock],environment);
  const inputHash = digest([
    join(root,'package.json'),lock,join(root,'tsconfig.json'),join(root,'vite.config.ts'),
    join(root,'index.html'),join(root,'client.html'),fileURLToPath(import.meta.url),
    join(root,'../web/app.css'),join(root,'../web/client.css'),...files(join(root,'src')),
  ],environment);
  const saved = readStamp(stamp);
  try {
    if (saved?.input === inputHash && saved.output === outputDigest()) {
      console.log('React UI unchanged; using verified existing assets.');
      return;
    }
  } catch { /* Missing or modified outputs require a rebuild. */ }
  // An unsuccessful install/build must never certify old assets as new.
  rmSync(stamp,{force:true});
  if (readStamp(dependencyStamp)?.hash !== depHash ||
      !existsSync(join(root,'node_modules','vite','package.json')) ||
      !existsSync(join(root,'node_modules','typescript','package.json'))) {
    npm(['ci','--include=dev','--no-audit','--no-fund']);
    atomicStamp(dependencyStamp,{hash:depHash});
  }
  npm(['run','build']);
  atomicStamp(stamp,{input:inputHash,output:outputDigest()});
  console.log('React UI prepared for Rust embedding.');
}
if (process.argv[1] && existsSync(process.argv[1]) && realpathSync(fileURLToPath(import.meta.url)) === realpathSync(process.argv[1])) {
  try { prepare(); } catch (error) { console.error(error.message); process.exitCode = 1; }
}
