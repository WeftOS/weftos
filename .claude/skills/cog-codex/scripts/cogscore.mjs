// cogscore.mjs: the shared heuristic that says how cog-shaped a source file is.
// Used by the cog-spotter hook (one file, after an edit) and the cog-gap scanner
// (every file on every branch). Stdlib only; no network; never throws on input.
//
// A file is cog-shaped when it does ONE job between streams: it reads from a
// socket, serial port, channel, topic or file, does one transform, buffer, bridge,
// filter or sink, and writes to another. The score is 0..100:
//   job match   up to 45  (best category's weighted keyword hits)
//   stream I/O  up to 20  (an input side AND an output side)
//   loop        up to 10  (a long-running read loop or ticker)
//   size fit    up to 10  (60..1500 lines; one job rarely needs more)
//   standalone  up to 15  (few crate-internal imports, so it lifts out cleanly)
// minus penalties for tests, fixtures, generated or vendored code, and files that
// are already part of a cog.

import fs from 'node:fs';

export const SOURCE_EXT = /\.(rs|py|ts|tsx|js|mjs|cjs|go|c|cc|cpp|h|kt|swift)$/i;

const SKIP_PATH = new RegExp(
  [
    '(^|/)(node_modules|target|dist|build|out|vendor|third_party|\\.git|\\.cargo-target)/',
    '(^|/)(tests?|benches|examples|fixtures|testdata|__tests__|mocks?)/',
    '(_test|_tests|\\.test|\\.spec|_spec|_bench|test_support|_fixtures?)\\.[a-z]+$',
    '\\.min\\.js$',
    '(^|/)(generated|gen)/',
    '\\.d\\.ts$',
  ].join('|'),
  'i',
);

// Paths that are already cogs (or the cog platform itself).
const COG_PATH = /(^|\/)(src\/cogs\/[^/]+|crates\/cog-[^/]+|cogs\/[^/]+\/src)\//i;
const PLATFORM_PATH = /(cogbus|cog_ingest|workload_runtime|cog[-_]sources|cogpkg|cog[-_]host|cog[-_]manager|cog[-_]repo|cog[-_]protocol)/i;
// Daemon, kernel and UI internals: cog-like jobs there are usually platform duties, so rank them lower.
const INTERNAL_PATH = /(^|\/)crates\/(clawft-(kernel|weave|core|gui[^/]*|cli|types)|weftos-(kernel|daemon))\/|(^|\/)extensions\//i;

// [category, job sentence, strong patterns (weight 3), weak patterns (weight 1)]
export const CATEGORIES = [
  ['ring-buffer', 'durable ring / write-behind buffer',
    [/ring\s*buffer/i, /write[-_ ]?behind/i, /\bwrite[-_ ]ahead\b|\bWAL\b/, /\bslot(s)?\b.*\bgeneration\b/i, /\bsegment\b.*\b(rotate|roll|seal)/i],
    [/\bVecDeque\b|\bdeque\b/, /\bfsync|sync_all|sync_data\b/, /\breplay/i, /\bcursor\b/i, /\bhead\b.*\btail\b/i]],
  ['gateway-intake', 'gateway: accept external clients and publish what they send',
    [/(TcpListener|UdpSocket|net\.createServer|dgram\.createSocket|socket\.socket\(|ListenAndServe|http\.server)/, /\b(ndjson|jsonl|newline[- ]delimited)\b/i],
    [/\baccept\(/, /\bbind\(/i, /\bread_line|readline|split\(\s*['"]\\n/, /\bpublish\b/i, /\bselect\(|epoll|mio::|tokio::select/]],
  ['collector-sink', 'collector: subscribe and write records to files or a store',
    [/\bsubscribe\b[\s\S]{0,400}\b(append|write_all|writeFileSync|appendFile|\.write\()/i, /\.jsonl\b/i],
    [/\brotate\b|\brotation\b/i, /\bOpenOptions::new\(\)[\s\S]{0,80}append\(true\)|['"]a['"]\)/, /\bflush\(/]],
  ['rate-limit', 'rate limiter (token / leaky bucket)',
    [/token[-_ ]?bucket|leaky[-_ ]?bucket|rate[-_ ]?limit/i],
    [/\bburst\b/i, /\brefill\b/i, /\bper[-_ ]?(second|sec|min)\b/i, /\bthrottl/i]],
  ['dedup', 'de-duplication by sequence or content hash',
    [/\bdedup(e|licat)?/i, /\bseen\s*(set|ids|hashes)?\b.*\b(insert|add|has|contains)/i],
    [/\bbloom\b/i, /\bseq(uence)?\b.*\bwindow\b/i, /\bduplicate/i, /\bHashSet\b|\bnew Set\(/]],
  ['schema-adapter', 'schema adapter / format converter',
    [/\bsenml\b/i, /\b(convert|transcode|normali[sz]e|adapt)\w*\s*\(/i],
    [/\bunit\b.*\bscale\b|\bscale\b.*\bunit\b/i, /\bmapping\b|\bfield[-_ ]?map/i, /\bschema\b/i, /\bserde_json::Value\b|JSON\.parse/]],
  ['mqtt-bridge', 'MQTT bridge',
    [/\bmqtt\b|rumqttc|paho|mosquitto|mqtt\.js/i], [/\bqos\b/i, /\bretain\b/i, /\bclient[-_]?id\b/i]],
  ['vda5050', 'VDA 5050 fleet connector',
    [/vda\s*-?5050|instantActions|\bagvPosition\b|\borderUpdateId\b/i], [/\bactionStates\b|\bnodeStates\b|\bedgeStates\b/]],
  ['opcua-bridge', 'OPC UA bridge', [/\bopc[-_ ]?ua\b|opcua|node-opcua|asyncua/i], [/\bNodeId\b|\bbrowse\b/i]],
  ['modbus-bridge', 'Modbus bridge', [/\bmodbus\b|tokio-modbus|pymodbus/i], [/\bholding\b|\bcoil(s)?\b|\bregister(s)?\b/i]],
  ['serial-bridge', 'serial / device bridge',
    [/serialport|tokio[-_]serial|\/dev\/tty(USB|ACM|S|AMA)|pyserial|serial\.Serial\(/i], [/\bbaud/i, /\bframe\b/i]],
  ['anomaly', 'anomaly / outlier detector',
    [/\banomal(y|ies|ous)\b|\boutlier/i, /\bz[-_ ]?score\b|\bewma\b|isolation[-_ ]?forest/i],
    [/\bbaseline\b/i, /\bthreshold\b/i, /\bstd(dev)?\b|\bvariance\b/i, /\bknn\b|\bnearest\b/i]],
  ['recorder-replay', 'recorder / replay',
    [/\brecord(er|ing)\b[\s\S]{0,300}\breplay/i, /--replay\b|\breplay(er)?\s*\(/i],
    [/\bplayback\b/i, /\bcapture\b/i, /\btimestamp\b/i, /\bspeed\b|\brealtime\b/i]],
  ['fan-in-out', 'fan-in / fan-out router',
    [/\bfan[-_ ]?(in|out)\b|\bmultiplex|\bdemultiplex|\bbroadcast\(/i],
    [/\broute(r|s)?\b/i, /\bmerge\b/i, /\bmpsc\b|\bbroadcast::/i]],
  ['window-aggregate', 'windowed aggregate / downsample',
    [/\b(tumbling|sliding|hopping)\s*window\b|\bdownsampl/i, /\baggregat(e|or|ion)\b/i],
    [/\bmin\b.*\bmax\b|\bmean\b|\bavg\b/i, /\bwindow\b/i]],
  ['filter', 'stream filter', [/\bfilter(s|ed)?\b.*\b(predicate|rule)s?\b/i], [/\bpredicate\b/i, /\bmatch(es)?\b.*\brule/i]],
  ['watchdog', 'watchdog / heartbeat / staleness monitor',
    [/\bwatchdog\b|\bstaleness\b|\blast[-_ ]?seen\b.*\b(stale|deadline)\b/i], [/\bheartbeat\b|\bliveness\b|\bstale\b/i, /\bdeadline\b|\btimeout\b/i]],
  ['notify', 'notifier', [/\bnotif(y|ier|ication)\b.*\b(webhook|ntfy|email|smtp|slack)\b/i], [/\bquiet[-_ ]?hours\b/i, /\balert\b/i]],
  ['object-upload', 'object-store uploader', [/\bIf-None-Match\b|\bput_object\b|\bmultipart\b.*\bupload\b|\bgcs\b|\bs3\b/i], [/\bbucket\b/i, /\bcontent[-_ ]?hash\b|\bblake3\b|\bsha256\b/i]],
  ['store-sink', 'vector-store sink', [/\/api\/v1\/store\/ingest|\bstore[-_ ]?ingest\b/i], [/\bvector\b/i, /\bembedding\b/i]],
  ['http-export', 'HTTP / SSE / WebSocket exporter', [/text\/event-stream|\bEventSource\b|\bWebSocket(Server|Upgrade)?\b|\bsse\b/i], [/\bbroadcast\b/i, /\blatest\b/i]],
  ['geofence', 'geofence / zone events', [/\bgeofence\b|\bpoint[-_ ]?in[-_ ]?polygon\b|\bzone\b.*\b(enter|exit|leave)\b/i], [/\bpolygon\b/i]],
  ['timer', 'timer / scheduler', [/\bcron\b.*\bschedul|\bschedul(e|er)\b.*\btick\b/i], [/\binterval\b/i, /\btick\b/i]],
  ['host-metrics', 'host metrics reader', [/\/sys\/class\/(hwmon|thermal)|\/proc\/(stat|meminfo|loadavg)/], [/\btemperature\b|\bfan\b|\bvoltage\b/i]],
  ['sensor-read', 'hardware sensor reader (use the sensor-cog skill)',
    [/\/dev\/i2c-|\bi2cdev\b|\bspidev\b|\/dev\/spidev|\bgpiochip\b|linux_embedded_hal|rppal/i], [/\bregister\b/i, /\baddress\b/i, /\bchecksum\b/i]],
  ['dsp-transform', 'signal transform (FFT, filter bank)', [/\bfft\b|\brustfft\b|\bwelch\b|\bgoertzel\b|\bbiquad\b/i], [/\bwindow(ing)?\b/i, /\bsample[-_ ]?rate\b/i]],
];

const INPUT_SIDE = /(TcpListener|UdpSocket|recv(_from)?\(|\.subscribe\(|subscribe\b|read_line|readline|serialport|\/dev\/tty|stdin|createServer|on\(['"](data|message)['"]|EventSource|mqtt|consume\(|Receiver<|\.recv\(\)|read_to_end|read_exact)/i;
const OUTPUT_SIDE = /(\.publish\(|publish\b|send_to\(|write_all\(|\.send\(|fetch\(|reqwest|ureq|requests\.post|POST|appendFile|writeFileSync|File::create|OpenOptions|println!\(\s*"\{\}"|stdout|Sender<|\.emit\(|ingest)/i;
const LOOP = /(\bloop\s*\{|while\s+(true|True|let\s+Some)|for\s+await|setInterval\(|select!\s*\{|while\s*\(\s*true\s*\)|serve_forever|run_forever|\.incoming\(\))/;
const INTERNAL_IMPORT = /^\s*(use\s+(crate|super)::|from\s+\.\.?\w*\s+import|import\s+.*from\s+['"]\.\.\/)/gm;

function countHits(text, pattern, cap = 4) {
  const g = new RegExp(pattern.source, pattern.flags.includes('g') ? pattern.flags : pattern.flags + 'g');
  let n = 0;
  for (const _ of text.matchAll(g)) {
    n += 1;
    if (n >= cap) break;
  }
  return n;
}

/** True when the path is a test, fixture, generated or vendored file. */
export function isSkippedPath(p) {
  return SKIP_PATH.test(p);
}

/** True when the path already belongs to a cog or the cog platform. */
export function isCogPath(p, cogDirs = []) {
  if (COG_PATH.test(p)) return true;
  return cogDirs.some((d) => d && (p === d || p.startsWith(d + '/')));
}

/**
 * Score one source file.
 * @param {string} p repo-relative or absolute path
 * @param {string} text file contents
 * @param {{cogDirs?: string[]}} [opts] directories that hold a cog.toml
 */
export function scoreSource(p, text, opts = {}) {
  const res = { path: p, score: 0, category: null, job: null, strong: 0, signals: [], loc: 0, alreadyCog: false };
  if (!SOURCE_EXT.test(p) || typeof text !== 'string') return res;
  const lines = text.split('\n');
  res.loc = lines.length;
  if (res.loc < 25 || text.length > 400_000) return res;

  let best = null;
  for (const [id, job, strong, weak] of CATEGORIES) {
    let s = 0;
    let st = 0;
    for (const r of strong) {
      const h = countHits(text, r, 3);
      s += 3 * h;
      st += h;
    }
    for (const r of weak) s += countHits(text, r, 3);
    if (st > 0 && (!best || s > best.s)) best = { id, job, s, st };
  }
  if (!best) return res; // no strong job evidence: not cog-shaped
  res.category = best.id;
  res.job = best.job;
  res.strong = best.st;
  let score = Math.min(45, 10 + best.s * 2.5);
  res.signals.push(`job:${best.id}(${best.s})`);

  const hasIn = INPUT_SIDE.test(text);
  const hasOut = OUTPUT_SIDE.test(text);
  if (hasIn && hasOut) { score += 20; res.signals.push('io:in+out'); }
  else if (hasIn || hasOut) { score += 7; res.signals.push(hasIn ? 'io:in' : 'io:out'); }

  const hasLoop = LOOP.test(text);
  if (hasLoop) { score += 10; res.signals.push('loop'); }
  // A cog sits between streams: without both I/O sides it needs repeated strong evidence.
  if (!(hasIn && hasOut) && !(best.st >= 2 && hasLoop)) { score -= 20; res.signals.push('no-stream'); }
  if (/(^|\/)(scripts?|tools\/ci|ci|\.github|xtask)\//i.test(p)) { score -= 15; res.signals.push('tooling'); }

  if (res.loc >= 60 && res.loc <= 1500) score += 10;
  else if (res.loc > 3000) { score -= 15; res.signals.push('big'); }

  const internal = (text.match(INTERNAL_IMPORT) || []).length;
  score += Math.max(0, 15 - internal * 3);
  if (internal > 4) res.signals.push(`coupled:${internal}`);

  if (isSkippedPath(p)) { score -= 40; res.signals.push('test-or-vendored'); }
  if (PLATFORM_PATH.test(p)) { score -= 25; res.signals.push('cog-platform'); }
  if (INTERNAL_PATH.test(p)) { score -= 15; res.signals.push('platform-internal'); }
  // MCU firmware is a leaf, not a placed cog.
  if (/#!\[no_std\]|\bembassy_|\besp_idf_|\besp_hal::|\bcortex_m\b/.test(text) || /(^|\/)crates\/[^/]*(edge-pad|-n6-|firmware|-fw)[^/]*\//i.test(p)) { score -= 30; res.signals.push('firmware'); }
  if (isCogPath(p, opts.cogDirs)) { res.alreadyCog = true; res.signals.push('already-cog'); }

  res.score = Math.max(0, Math.min(100, Math.round(score)));
  const g = codexGrade(p, text, res.signals);
  res.grade = g.grade;
  res.checks = g.checks;
  return res;
}

/**
 * First-pass codex grade (docs/cogs/cog-codex.md section 6) from what the text shows.
 * Only failing checks the text can prove are listed; a human or agent confirms K1, K2, K7.
 * Returns { grade: 'fits?' | 'split' | 'not-a-cog', checks: ['K11', ...] }.
 */
export function codexGrade(p, text, signals = []) {
  const checks = [];
  const has = (s) => signals.includes(s);
  if (has('firmware')) checks.push('K5');
  if (has('cog-platform') || has('platform-internal')) checks.push('K4');
  const eframeApp = /impl\s+eframe::App\s+for/.test(text);
  const draws = eframeApp || /\begui::(Ui|Context|CentralPanel|Window)\b|\bratatui::|text\/html|<html|Html\(/.test(text);
  const device = /serialport|tokio[-_]serial|\/dev\/(tty|i2c|spidev)|rppal|i2cdev/.test(text);
  if (eframeApp) checks.push('K11');
  if (draws && (device || has('io:in+out'))) checks.push('K3');
  if (draws && device) checks.push('K6');
  if (/(\$HOME|homedir\(\)|home_dir\(\)|~\/)\S*\.(weftos|clawft)/.test(text)) checks.push('K7');
  let grade = 'fits?';
  if (checks.includes('K4') || checks.includes('K5')) grade = 'not-a-cog';
  else if (checks.length) grade = 'split';
  return { grade, checks };
}

/** Effort to reach a placed, tested cog: S / M / L. */
export function effortOf(r) {
  const coupled = r.signals.find((s) => s.startsWith('coupled:'));
  const c = coupled ? Number(coupled.split(':')[1]) : 0;
  if (r.loc < 300 && c <= 2) return 'S';
  if (r.loc < 1200 && c <= 6) return 'M';
  return 'L';
}

/** Proposed cog id: category, refined by the file stem when it adds meaning. */
export function proposeName(r) {
  const stem = (r.path.split('/').pop() || '').replace(/\.[^.]+$/, '').toLowerCase().replace(/[_\s]+/g, '-');
  const generic = new Set(['main', 'lib', 'mod', 'index', 'app', 'server', 'client', 'util', 'utils']);
  const base = r.category || 'cog';
  if (!stem || generic.has(stem) || base.includes(stem)) return base;
  return `${stem}-${base}`.replace(/-+/g, '-').slice(0, 48);
}

// ---------------------------------------------------------------- library

/** Minimal parser for the library TOML: [[cog]] tables of string and string-array values. */
export function parseLibrary(src) {
  const cogs = [];
  let cur = null;
  for (const raw of src.split('\n')) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    if (line === '[[cog]]') { cur = {}; cogs.push(cur); continue; }
    if (!cur) continue;
    const m = line.match(/^([a-z_]+)\s*=\s*(.*)$/);
    if (!m) continue;
    const [, k, v] = m;
    try { cur[k] = JSON.parse(v); } catch { cur[k] = v.replace(/^"|"$/g, ''); }
  }
  return cogs;
}

/** Library search order: explicit path, $COG_LIBRARY, weftos-cogs checkouts, bundled snapshot. */
export function loadLibrary(explicit) {
  const home = process.env.HOME || '';
  const here = new URL('.', import.meta.url).pathname;
  const candidates = [
    explicit,
    process.env.COG_LIBRARY,
    `${home}/dev/weftos-cogs/docs/cogs/software-cogs.toml`,
    `${here}../../cog-library/software-cogs.toml`,
  ].filter(Boolean);
  for (const c of candidates) {
    try {
      return { path: c, cogs: parseLibrary(fs.readFileSync(c, 'utf8')) };
    } catch { /* try next */ }
  }
  return { path: null, cogs: [] };
}

/** Library entries related to this category, best status first. */
export function matchLibrary(category, lib) {
  const rank = { exists: 0, building: 1, candidate: 2, idea: 3 };
  return lib.cogs
    .filter((c) => Array.isArray(c.scan) && c.scan.includes(category))
    .sort((a, b) => (rank[a.status] ?? 9) - (rank[b.status] ?? 9));
}

/**
 * The exists/building entry that already does this job, or null. An entry covers a find
 * when one of its `paths` prefixes the find's path, or when the find's category is the
 * entry's FIRST scan key (its own job). Other scan keys only make it "related".
 */
export function coveringCog(category, filePath, lib) {
  const live = lib.cogs.filter((c) => c.status === 'exists' || c.status === 'building');
  const byPath = live.find((c) => Array.isArray(c.paths) && c.paths.some((pre) => filePath.includes(pre)));
  if (byPath) return byPath;
  return live.find((c) => Array.isArray(c.scan) && c.scan[0] === category) || null;
}
