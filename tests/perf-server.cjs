// Local-only deterministic fixture server for the Windows performance baseline.
// Serves one static page per tab path (/p0../pN) from perf-page.html and an
// /events log with monotonic request timestamps. No remote resources, timers,
// animations, or per-request generated content.
'use strict';

const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');

const port = Number.parseInt(process.argv[2] || '18766', 10);
if (!Number.isInteger(port) || port <= 0 || port > 65535) {
  console.error('PERF_SERVER_ERROR invalid port');
  process.exit(2);
}

const templatePath = path.join(__dirname, 'perf-page.html');
const template = fs.readFileSync(templatePath, 'utf8');
const started = process.hrtime.bigint();
const events = [];

function record(req, pathname) {
  events.push({
    seq: events.length + 1,
    path: pathname,
    epoch_ms: Date.now(),
    monotonic_ms: Number((process.hrtime.bigint() - started) / 1000000n),
  });
}

function json(res, status, body) {
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store',
  });
  res.end(body);
}

const server = http.createServer((req, res) => {
  let pathname;
  try {
    pathname = new URL(req.url, 'http://127.0.0.1').pathname;
  } catch {
    res.writeHead(400, { 'Cache-Control': 'no-store' });
    res.end('bad request');
    return;
  }

  if (pathname === '/events') {
    json(res, 200, JSON.stringify(events));
    return;
  }

  const match = /^\/p(\d+)$/.exec(pathname);
  if (match) {
    record(req, pathname);
    const marker = `PERF_READY_${match[1]}`;
    const body = template.split('__PERF_MARKER__').join(marker);
    res.writeHead(200, {
      'Content-Type': 'text/html; charset=utf-8',
      'Cache-Control': 'no-store',
      'Content-Length': Buffer.byteLength(body),
    });
    res.end(body);
    return;
  }

  record(req, pathname);
  res.writeHead(404, {
    'Content-Type': 'text/plain; charset=utf-8',
    'Cache-Control': 'no-store',
  });
  res.end('not found');
});

server.on('error', (error) => {
  console.error(`PERF_SERVER_ERROR ${error.code || error.message}`);
  process.exitCode = 1;
});

server.listen(port, '127.0.0.1', () => {
  console.log(`PERF_SERVER_READY ${port}`);
});
