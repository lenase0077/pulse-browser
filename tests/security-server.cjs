// Local-only fixture server. /events exposes which endpoints were requested.
const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');

const events = [];
const fixture = fs.readFileSync(path.join(__dirname, 'security-fixture.html'));
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  if (url.pathname === '/events') {
    res.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
    return res.end(JSON.stringify(events));
  }
  events.push(url.pathname);
  if (url.pathname === '/') {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    return res.end(fixture);
  }
  if (url.pathname === '/download') {
    res.writeHead(200, {
      'Content-Type': 'application/octet-stream',
      'Content-Disposition': 'attachment; filename="pulse-security-fixture-7a59c2.txt"',
    });
    return res.end('Pulse local security test; no executable content.\n');
  }
  if (url.pathname === '/popup') {
    res.writeHead(200, { 'Content-Type': 'text/html' });
    return res.end('<title>Popup fixture reached</title>');
  }
  res.writeHead(404);
  res.end();
});

server.listen(18765, '127.0.0.1', () => console.log('Security fixture: http://127.0.0.1:18765/'));
