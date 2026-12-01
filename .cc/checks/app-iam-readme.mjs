import fs from 'node:fs';

const fails = [];
const fail = (m) => fails.push(m);

function actionsOf(policy) {
  const out = [];
  const st = Array.isArray(policy.Statement) ? policy.Statement : [policy.Statement];
  for (const s of st) {
    const a = Array.isArray(s.Action) ? s.Action : [s.Action];
    const r = Array.isArray(s.Resource) ? s.Resource : [s.Resource];
    out.push({ effect: s.Effect, actions: a.filter(Boolean), resources: r.filter(Boolean) });
  }
  return out;
}

// ---- IAM policy
let policy;
try {
  policy = JSON.parse(fs.readFileSync('deploy/iam-policy.json', 'utf8'));
} catch (e) {
  fail('deploy/iam-policy.json missing or invalid JSON: ' + e.message);
}
if (policy) {
  const stmts = actionsOf(policy).filter((s) => s.effect === 'Allow');
  const all = stmts.flatMap((s) => s.actions);
  for (const a of all) {
    if (a === '*' || a.endsWith(':*') || a.includes('*')) fail(`wildcard action ${a}`);
  }
  for (const need of ['s3:AbortMultipartUpload', 'ssm:GetParameter', 'ssm:PutParameter', 's3:ListBucket']) {
    if (!all.includes(need)) fail(`policy lacks ${need}`);
  }
  const lb = stmts.filter((s) => s.actions.includes('s3:ListBucket'));
  if (!lb.some((s) => s.resources.some((r) => /^arn:aws[a-z-]*:s3:::[^/*]+$/.test(r)))) {
    fail('s3:ListBucket is not on a bucket-level ARN (arn:aws:s3:::bucket)');
  }
  for (const s of stmts) {
    for (const r of s.resources) {
      const m = r.match(/^arn:[^:]*:[^:]*:[^:]*:[^:]*:(.*)$/);
      const tail = m ? m[1] : r.replace(/^arn:[^:]*:s3:::/, '');
      if (tail.includes('//')) fail(`ARN has '//': ${r}`);
    }
  }
  if (fs.existsSync('design/store-iam.md')) {
    const txt = fs.readFileSync('design/store-iam.md', 'utf8');
    const wanted = new Set(txt.match(/\b(?:s3|ssm):[A-Za-z]+\b/g) || []);
    for (const a of wanted) if (!all.includes(a)) fail(`policy lacks ${a} listed in design/store-iam.md`);
  }
}

// ---- README
let readme = '';
try {
  readme = fs.readFileSync('README.md', 'utf8');
} catch (e) {
  fail('README.md missing');
}
if (readme) {
  for (const s of ['AWS_REGION', 'S3_BUCKET', 'SSM_PREFIX', 'ADMIN_KEY', '--form-string', 'X-Admin-Key', '/f/{id}/{filename}', 'deploy/iam-policy.json', 'openssl rand -hex 24']) {
    if (!readme.includes(s)) fail(`README lacks "${s}"`);
  }
  for (const s of ['changeme', 'devkey']) {
    if (readme.includes(s)) fail(`README still contains stale "${s}"`);
  }
  if (/object tags/i.test(readme)) fail('README still mentions "object tags"');
}

if (fails.length) {
  console.error('FAIL: ' + fails.join('; '));
  process.exit(1);
}
console.log('ok');
