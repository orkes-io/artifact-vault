// app-config-errors: the real binary refuses bad configuration fast, naming everything.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { execSync } from 'node:child_process';

function fail(msg) {
  console.error('FAIL app-config-errors: ' + msg);
  process.exit(1);
}

const root = execSync('git rev-parse --show-toplevel', { encoding: 'utf8' }).trim();
process.chdir(root);

const build = spawnSync('cargo', ['build', '--release', '-p', 'av-app'], {
  encoding: 'utf8',
  timeout: 900000,
});
if (build.status !== 0) {
  fail('cargo build --release -p av-app failed: ' + ((build.stderr || '').trim().split('\n').pop() || 'no output'));
}
const bin = root + '/target/release/artifact-vault';
if (!existsSync(bin)) fail('binary target/release/artifact-vault not found after build');

const SHORT = 'Zq7Kp9Xw'; // 8 chars, distinctive

function run(name, env, { missing, mustHaveLen }) {
  return new Promise((resolve) => {
    const base = { PATH: process.env.PATH || '/usr/bin:/bin', HOME: process.env.HOME || '/tmp' };
    const child = spawn(bin, [], { env: { ...base, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    const t0 = Date.now();
    child.stdout.on('data', (d) => (out += d));
    child.stderr.on('data', (d) => (out += d));
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      fail(`${name}: still running after 2.5 s (must exit within 2 s)`);
    }, 2500);
    child.on('close', (code) => {
      clearTimeout(timer);
      const ms = Date.now() - t0;
      if (code !== 2) fail(`${name}: exit code ${code}, expected 2`);
      if (ms > 2000) fail(`${name}: took ${ms} ms, expected within 2000`);
      for (const v of missing) {
        if (!new RegExp('\\b' + v + '\\b').test(out)) fail(`${name}: output does not name ${v}`);
      }
      for (const v of ['AWS_REGION', 'S3_BUCKET', 'SSM_PREFIX']) {
        if (!missing.includes(v) && new RegExp('\\b' + v + '\\b').test(out)) {
          fail(`${name}: output names ${v} although it was set`);
        }
      }
      if (!/openssl rand/.test(out)) fail(`${name}: output lacks the openssl hint`);
      if (mustHaveLen && !/\b16\b/.test(out)) fail(`${name}: output does not state the 16 character minimum`);
      if (out.includes(SHORT) || out.includes(SHORT.slice(0, 4))) fail(`${name}: output echoes the admin key`);
      if (/listening/i.test(out)) fail(`${name}: output says listening`);
      resolve();
    });
  });
}

const good = { AWS_REGION: 'us-east-1', S3_BUCKET: 'av-test-bucket', SSM_PREFIX: '/artifact-vault/test' };

await run('all missing', {}, { missing: ['AWS_REGION', 'S3_BUCKET', 'SSM_PREFIX', 'ADMIN_KEY'] });
await run(
  'two missing',
  { AWS_REGION: 'us-east-1', S3_BUCKET: 'av-test-bucket' },
  { missing: ['SSM_PREFIX', 'ADMIN_KEY'] },
);
await run('short key', { ...good, ADMIN_KEY: SHORT }, { missing: ['ADMIN_KEY'], mustHaveLen: true });

console.log('PASS app-config-errors');
