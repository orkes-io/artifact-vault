// app-ready-and-logs: starts the real artifact-vault binary against an in-check fake S3+SSM
// HTTP server and checks the banner, /health, the access log (no keys, no query string),
// request ids, router-level plain-text errors, and SIGTERM behaviour.
import http from 'node:http';
import net from 'node:net';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

let child = null;
let fake = null;
let tmp = null;

function cleanup() {
  try { if (child && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL'); } catch {}
  try { if (fake) fake.close(); } catch {}
  try { if (tmp) fs.rmSync(tmp, { recursive: true, force: true }); } catch {}
}
function fail(msg) {
  cleanup();
  console.error(`FAIL app-ready-and-logs: ${String(msg).replace(/\s+/g, ' ').slice(0, 400)}`);
  process.exit(1);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(fn, ms, what) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() > end) fail(`timed out waiting for ${what}`);
    await sleep(50);
  }
}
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
function request(port, method, p, headers = {}) {
  return new Promise((resolve, reject) => {
    const r = http.request({ host: '127.0.0.1', port, method, path: p, headers, timeout: 10000, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => resolve({ status: res.statusCode, statusMessage: res.statusMessage, headers: res.headers, body: Buffer.concat(chunks).toString('utf8') }));
      res.on('error', reject);
    });
    r.on('timeout', () => r.destroy(new Error(`timeout on ${method} ${p}`)));
    r.on('error', reject);
    r.end();
  });
}
async function req(port, method, p, headers) {
  try { return await request(port, method, p, headers); } catch (e) { return fail(`${method} ${p.split('?')[0]} failed: ${e.message}`); }
}

// ---- fake AWS: any S3 request -> 200 empty XML; SSM GetParametersByPath -> empty list; other SSM -> ParameterNotFound
function startFake() {
  return new Promise((resolve) => {
    const srv = http.createServer((rq, rs) => {
      rq.resume();
      rq.on('end', () => {
        const target = rq.headers['x-amz-target'];
        if (target) {
          if (/GetParametersByPath/.test(target)) {
            rs.writeHead(200, { 'content-type': 'application/x-amz-json-1.1' });
            rs.end('{"Parameters":[]}');
          } else {
            rs.writeHead(400, { 'content-type': 'application/x-amz-json-1.1', 'x-amzn-errortype': 'ParameterNotFound' });
            rs.end('{"__type":"ParameterNotFound","message":"Parameter not found."}');
          }
          return;
        }
        if (rq.method === 'HEAD') { rs.writeHead(200); rs.end(); return; }
        rs.writeHead(200, { 'content-type': 'application/xml' });
        rs.end('<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>av-test-bucket</Name><Prefix></Prefix><KeyCount>0</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated></ListBucketResult>');
      });
    });
    srv.listen(0, '127.0.0.1', () => { fake = srv; resolve(srv.address().port); });
  });
}

const rand = (n) => crypto.randomBytes(n).toString('hex');
const b64u = () => crypto.randomBytes(32).toString('base64url');

const ADMIN_KEY = `adm${rand(14)}`; // 31 chars
const KEY_QUERY = `ak_${b64u()}`;
const KEY_HEADER = `ak_${b64u()}`;
const KEY_BASIC = `ak_${b64u()}`;
const WRONG_ADMIN = `wrongadm${rand(10)}`;
const secrets = { ADMIN_KEY, KEY_QUERY, KEY_HEADER, KEY_BASIC, WRONG_ADMIN };

// ---- build (bounded) -----------------------------------------------------------------
const build = spawnSync('cargo', ['build', '--release', '-p', 'av-app'], { stdio: ['ignore', 'ignore', 'pipe'], timeout: 280000, encoding: 'utf8' });
if (build.error || build.status !== 0) {
  fail(`cargo build --release -p av-app failed: ${(build.error && build.error.message) || String(build.stderr || '').split('\n').filter(Boolean).slice(-2).join(' | ')}`);
}
const BIN = path.resolve('target/release/artifact-vault');
if (!fs.existsSync(BIN)) fail('target/release/artifact-vault was not produced');

tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'av-ready-'));
const fakePort = await startFake();
const port = await freePort();

let out = '';
const t0 = Date.now();
child = spawn(BIN, [], {
  cwd: tmp,
  stdio: ['ignore', 'pipe', 'pipe'],
  env: {
    PATH: process.env.PATH,
    HOME: tmp,
    AWS_REGION: 'us-east-1',
    S3_BUCKET: 'av-test-bucket',
    SSM_PREFIX: '/av/test',
    ADMIN_KEY,
    PORT: String(port),
    AWS_ENDPOINT_URL: `http://127.0.0.1:${fakePort}`,
    AWS_ACCESS_KEY_ID: 'AKIAFAKEFAKEFAKEFAKE',
    AWS_SECRET_ACCESS_KEY: 'fakefakefakefakefakefakefakefakefakefake',
    AWS_EC2_METADATA_DISABLED: 'true',
  },
});
child.stdout.on('data', (d) => { out += d.toString('utf8'); });
child.stderr.on('data', (d) => { out += d.toString('utf8'); });
let exited = null;
const closed = new Promise((resolve) => child.on('close', (code, signal) => { exited = { code, signal }; resolve(exited); }));

// ---- 1. normal start ---------------------------------------------------------------
await until(() => {
  if (exited) fail(`binary exited early (code ${exited.code}): ${out.split('\n').filter(Boolean).slice(-3).join(' | ')}`);
  return /ready in/i.test(out);
}, 20000, 'the "ready in" line');

if (!/us-east-1/.test(out)) fail('banner does not show the region');
if (!out.split('\n').some((l) => /s3:\/\/av-test-bucket/.test(l) && /\bok\b/.test(l))) fail('banner has no storage line with ok');
if (!out.split('\n').some((l) => /ssm/i.test(l) && /\/av\/test/.test(l) && /\bok\b/.test(l))) fail('banner has no key store line with ok');
if (!/listening/i.test(out) || !new RegExp(`:${port}\\b`).test(out)) fail('banner has no listening address with the port');

const h = await req(port, 'GET', '/health', {});
if (h.status !== 200) fail(`/health without a key answered ${h.status}`);
if (Date.now() - t0 > 20000) fail('health answered too late');
if (exited) fail('process did not stay running');

// ---- 2. banner hides the admin key ---------------------------------------------------
function assertNoSecrets(text, where) {
  for (const [name, val] of Object.entries(secrets)) {
    if (text.includes(val)) fail(`${where} contains ${name}`);
    if (text.includes(val.slice(0, 12))) fail(`${where} contains the 12-character prefix of ${name}`);
  }
  if (/api_key=/.test(text)) fail(`${where} contains "api_key="`);
}
assertNoSecrets(out, 'startup output');

// ---- 3. keys sent three ways + request ids ------------------------------------------
const reqs = [
  { name: 'query', method: 'GET', p: '/f/AbCdEfGh/release.zip', q: `?api_key=${KEY_QUERY}`, headers: { 'X-Request-Id': 'client-chosen-id-1' } },
  { name: 'header', method: 'GET', p: '/f/AbCdEfGh/release.zip', q: '', headers: { 'X-Api-Key': KEY_HEADER, 'X-Request-Id': 'client-chosen-id-2' } },
  { name: 'basic', method: 'GET', p: '/f/AbCdEfGh', q: '', headers: { Authorization: 'Basic ' + Buffer.from(`user:${KEY_BASIC}`).toString('base64') } },
  { name: 'admin', method: 'DELETE', p: '/files/AbCdEfGh', q: '', headers: { 'X-Admin-Key': ADMIN_KEY } },
  { name: 'admin-wrong', method: 'DELETE', p: '/files/AbCdEfGh', q: '', headers: { 'X-Admin-Key': WRONG_ADMIN } },
];
const results = await Promise.all(reqs.map((r) => req(port, r.method, r.p + r.q, r.headers)));
const ids = new Set();
results.forEach((res, i) => {
  const r = reqs[i];
  const id = res.headers['x-request-id'];
  if (!id || !id.startsWith('req_')) fail(`${r.name}: response has no server-made X-Request-Id starting with req_`);
  if (/^client-chosen/.test(id)) fail(`${r.name}: server echoed the client's X-Request-Id`);
  if (ids.has(id)) fail(`${r.name}: request id repeated`);
  ids.add(id);
  if (res.body.includes(KEY_QUERY) || res.body.includes(KEY_HEADER) || res.body.includes(KEY_BASIC) || res.body.includes(ADMIN_KEY)) fail(`${r.name}: response body echoes a key`);
});
if (!h.headers['x-request-id'] || !h.headers['x-request-id'].startsWith('req_')) fail('/health response has no req_ X-Request-Id');

// the access log line appears when the response body ends: wait for every id
await until(() => results.every((res) => out.includes(res.headers['x-request-id'])), 5000, 'access log lines carrying each request id');
const lines = out.split('\n');
results.forEach((res, i) => {
  const r = reqs[i];
  const id = res.headers['x-request-id'];
  const line = lines.find((l) => l.includes(id));
  if (!line) fail(`${r.name}: no access log line for ${id}`);
  if (!line.includes(r.p)) fail(`${r.name}: access log line lacks the path ${r.p}`);
  if (!line.includes(r.method)) fail(`${r.name}: access log line lacks the method`);
  if (!new RegExp(`\\b${res.status}\\b`).test(line)) fail(`${r.name}: access log line lacks the status ${res.status}`);
  if (line.includes('?')) fail(`${r.name}: access log line contains a query string`);
});
assertNoSecrets(out, 'service output after keyed requests');

// ---- 4. router-level errors ----------------------------------------------------------
function assertPlainError(res, status, what) {
  if (res.status !== status) fail(`${what}: expected ${status}, got ${res.status}`);
  if (!res.statusMessage) fail(`${what}: empty reason phrase`);
  if (!/^text\/plain/i.test(res.headers['content-type'] || '')) fail(`${what}: content-type is ${res.headers['content-type']}`);
  if (!res.headers['x-error-code']) fail(`${what}: no X-Error-Code header`);
  const b = res.body;
  if (!b.endsWith('\n')) fail(`${what}: body does not end with a newline`);
  const t = b.trim();
  if (!t || t.includes('\n')) fail(`${what}: body is not a single line`);
  if (t.length > 200) fail(`${what}: body is ${t.length} characters`);
  if (!/[.!?]$/.test(t)) fail(`${what}: body is not a sentence`);
  if (!res.headers['x-request-id'] || !res.headers['x-request-id'].startsWith('req_')) fail(`${what}: no req_ X-Request-Id`);
}
assertPlainError(await req(port, 'GET', '/no/such/route', {}), 404, 'unknown path');
assertPlainError(await req(port, 'DELETE', '/health', {}), 405, 'DELETE /health');

// ---- 5. SIGTERM ------------------------------------------------------------------------
const tk = Date.now();
child.kill('SIGTERM');
const res = await Promise.race([closed, sleep(5000).then(() => null)]);
if (!res) fail('process did not exit within 5 seconds of SIGTERM');
if (res.code !== 0) fail(`exit code after SIGTERM was ${res.code} (signal ${res.signal})`);
if (Date.now() - tk > 5500) fail('SIGTERM exit took longer than 5 seconds');
if (!/stopping/i.test(out)) fail('no "stopping" line after SIGTERM');
if (!/stopped/i.test(out)) fail('no "stopped" line after SIGTERM');
assertNoSecrets(out, 'final service output');

cleanup();
console.log('PASS app-ready-and-logs');
process.exit(0);
