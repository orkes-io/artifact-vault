// app-aws-failures: the real artifact-vault binary against a refused AWS endpoint and a hung one.
// (a) closed port  -> exit 3 within 10 s, stderr names s3://bucket and ssm prefix, each with an AWS code.
// (b) blackhole    -> exit 3 within 10 s with Timeout; /health answers 200 at ~2 s without touching
//                     the blackhole; a download with a wrong key meanwhile gets 503 + Retry-After, not 401.
import { spawn, spawnSync } from 'node:child_process';
import net from 'node:net';
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';

const HARD_LIMIT_MS = 60000;
const EXIT_LIMIT_MS = 10500; // "within 10 seconds", plus scheduling slack
const BUCKET = 'av-check-bucket';
const PREFIX = '/av-check/prefix';
const ADMIN_KEY = 'adminkey-0123456789-abcdefghijklmnop';

const children = [];
const servers = [];
function cleanup() {
  for (const c of children) { try { c.kill('SIGKILL'); } catch {} }
  for (const s of servers) { try { s.close(); } catch {} }
}
function fail(msg) {
  console.error('FAIL app-aws-failures: ' + msg);
  cleanup();
  process.exit(1);
}
const hard = setTimeout(() => fail(`check exceeded ${HARD_LIMIT_MS} ms`), HARD_LIMIT_MS);
hard.unref();

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.once('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const p = s.address().port;
      s.close(() => resolve(p));
    });
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function request(port, method, urlPath, headers = {}, timeoutMs = 3000) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: '127.0.0.1', port, method, path: urlPath, headers, agent: false, timeout: timeoutMs },
      (res) => {
        const chunks = [];
        res.on('data', (d) => chunks.push(d));
        res.on('end', () => resolve({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks).toString('utf8') }));
        res.on('error', reject);
      },
    );
    req.on('timeout', () => req.destroy(new Error(`no reply within ${timeoutMs} ms for ${method} ${urlPath}`)));
    req.on('error', reject);
    req.end();
  });
}

// Build the real binary (no-op when up to date).
const root = process.cwd();
const bin = path.join(root, 'target', 'release', 'artifact-vault');
{
  const b = spawnSync('cargo', ['build', '--release', '-p', 'av-app'], { cwd: root, stdio: ['ignore', 'ignore', 'pipe'], timeout: 540000 });
  if (b.status !== 0) fail('cargo build --release -p av-app failed: ' + String(b.stderr || b.error || '').split('\n').slice(-3).join(' | '));
  if (!fs.existsSync(bin)) fail('target/release/artifact-vault was not produced');
}

function startBinary(endpoint, port) {
  const env = {
    PATH: process.env.PATH,
    HOME: process.env.TMPDIR || '/tmp',
    AWS_REGION: 'us-east-1',
    S3_BUCKET: BUCKET,
    SSM_PREFIX: PREFIX,
    ADMIN_KEY,
    PORT: String(port),
    AWS_ENDPOINT_URL: endpoint,
    AWS_ACCESS_KEY_ID: 'AKIAIOSFODNN7EXAMPLE',
    AWS_SECRET_ACCESS_KEY: 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY',
    AWS_EC2_METADATA_DISABLED: 'true',
  };
  const t0 = Date.now();
  const child = spawn(bin, [], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  children.push(child);
  const state = { out: '', err: '', exit: null, exitAt: null, t0, child };
  child.stdout.on('data', (d) => { state.out += d; });
  child.stderr.on('data', (d) => { state.err += d; });
  state.done = new Promise((resolve) => {
    child.on('exit', (code, sig) => { state.exit = code === null ? `signal:${sig}` : code; state.exitAt = Date.now(); resolve(); });
    child.on('error', (e) => { state.exit = 'spawn-error:' + e.message; state.exitAt = Date.now(); resolve(); });
  });
  return state;
}

async function waitExit(state, label) {
  const limit = new Promise((r) => setTimeout(() => r('timeout'), EXIT_LIMIT_MS + 2500));
  const r = await Promise.race([state.done.then(() => 'exited'), limit]);
  if (r === 'timeout') fail(`${label}: process still running ${EXIT_LIMIT_MS + 2500} ms after start; it must exit non-zero within 10 s. stderr: ${state.err.slice(0, 200)}`);
  const took = state.exitAt - state.t0;
  if (state.exit !== 3) fail(`${label}: exit code ${state.exit}, expected 3 (probe failure). stderr: ${state.err.slice(0, 300)}`);
  if (took > EXIT_LIMIT_MS) fail(`${label}: exited after ${took} ms, expected within 10 s`);
  return took;
}

function lineWith(stderr, needle) {
  return stderr.split('\n').filter((l) => l.includes(needle));
}

function checkNamesAndCodes(label, stderr, codeRe, codeDesc) {
  const s3 = `s3://${BUCKET}`;
  const ssm = `ssm ${PREFIX}`;
  if (!stderr.includes(s3)) fail(`${label}: stderr does not name ${s3}: ${stderr.slice(0, 300)}`);
  if (!stderr.includes(ssm)) fail(`${label}: stderr does not name "${ssm}": ${stderr.slice(0, 300)}`);
  const allCodes = stderr.match(new RegExp(codeRe.source, 'g')) || [];
  for (const [name, needle] of [['bucket', s3], ['ssm prefix', ssm]]) {
    const lines = lineWith(stderr, needle);
    const ok = lines.some((l) => codeRe.test(l)) || allCodes.length >= 2;
    if (!ok) fail(`${label}: the ${name} (${needle}) is not named with ${codeDesc}: ${lines.join(' / ').slice(0, 300)}`);
  }
  if (stderr.includes(ADMIN_KEY) || stderr.includes(ADMIN_KEY.slice(0, 12))) fail(`${label}: stderr contains the admin key`);
}

(async () => {
  // ---------- (a) refused connection ----------
  {
    const closed = await freePort();
    const port = await freePort();
    const st = startBinary(`http://127.0.0.1:${closed}`, port);
    const took = await waitExit(st, 'refused endpoint');
    // An AWS code is a CamelCase word: "AWS said DispatchFailure", "AWS said Timeout", ...
    checkNamesAndCodes('refused endpoint', st.err, /AWS said [A-Z][A-Za-z0-9]+/, 'an "AWS said <Code>" error code');
    if (/listening|listen(ing)? on/i.test(st.out + st.err) && !/cannot use/.test(st.err)) fail('refused endpoint: process announced it was listening');
    console.log(`ok (a) refused endpoint: exit 3 after ${took} ms`);
  }

  // ---------- (b) hung endpoint ----------
  {
    let connections = 0;
    const bh = net.createServer((sock) => {
      connections++;
      sock.on('error', () => {});
      sock.on('data', () => {}); // swallow, never answer
    });
    servers.push(bh);
    await new Promise((r) => bh.listen(0, '127.0.0.1', r));
    const bhPort = bh.address().port;
    const port = await freePort();
    const st = startBinary(`http://127.0.0.1:${bhPort}`, port);

    // About 2 s after start: health must answer 200 and cause no AWS connection.
    await sleep(2000 - (Date.now() - st.t0));
    if (st.exit !== null) fail(`hung endpoint: process exited at ${Date.now() - st.t0} ms (code ${st.exit}) before the probe deadline; stderr: ${st.err.slice(0, 200)}`);

    const before = connections;
    let h;
    try { h = await request(port, 'GET', '/health'); }
    catch (e) { fail(`hung endpoint: GET /health at ~2 s failed: ${e.message}`); }
    if (h.status !== 200) fail(`hung endpoint: GET /health at ~2 s answered ${h.status}, expected 200`);
    // Many health requests at once: if each made an AWS call to the hung endpoint, connections would grow with them.
    const N = 30;
    const many = await Promise.allSettled(Array.from({ length: N }, () => request(port, 'GET', '/health')));
    const bad = many.filter((r) => r.status !== 'fulfilled' || r.value.status !== 200).length;
    if (bad) fail(`hung endpoint: ${bad} of ${N} concurrent /health requests did not answer 200 while the probe hung`);
    await sleep(300);
    const grew = connections - before;
    if (grew > 5) fail(`hung endpoint: ${N + 1} /health requests caused ${grew} new connections to the AWS endpoint; health must make no AWS call`);

    // Download with a wrong key while probes still run: 503 + Retry-After, never 401.
    let d;
    try { d = await request(port, 'GET', '/f/3kTgR7mQ/release.zip', { 'X-Api-Key': 'ak_wrong-key-for-the-check' }); }
    catch (e) { fail(`hung endpoint: download request during the probe failed: ${e.message}`); }
    if (d.status === 401) fail('hung endpoint: wrong-key download during the probe answered 401, must be 503');
    if (d.status !== 503) fail(`hung endpoint: download during the probe answered ${d.status}, expected 503`);
    if (!d.headers['retry-after']) fail('hung endpoint: 503 during the probe has no Retry-After header');
    if (!/^text\/plain/i.test(d.headers['content-type'] || '')) fail(`hung endpoint: 503 content-type is "${d.headers['content-type']}", expected text/plain`);
    const body = d.body;
    if (!body.endsWith('\n') || body.trim().length === 0 || body.trim().length > 200 || body.trim().includes('\n')) {
      fail(`hung endpoint: 503 body is not one plain-text sentence of at most 200 chars: ${JSON.stringify(body.slice(0, 250))}`);
    }
    if (body.includes('ak_wrong-key-for-the-check')) fail('hung endpoint: 503 body echoes the key sent');
    if (d.headers['www-authenticate']) fail('hung endpoint: 503 carries a WWW-Authenticate challenge');

    const took = await waitExit(st, 'hung endpoint');
    checkNamesAndCodes('hung endpoint', st.err, /Timeout/, 'the code Timeout');
    console.log(`ok (b) hung endpoint: /health 200 at ~2 s (+${grew} AWS connections), download 503 Retry-After ${d.headers['retry-after']}, exit 3 after ${took} ms`);
  }

  cleanup();
  console.log('PASS app-aws-failures');
  process.exit(0);
})().catch((e) => fail('unexpected error: ' + (e && e.stack || e)));
