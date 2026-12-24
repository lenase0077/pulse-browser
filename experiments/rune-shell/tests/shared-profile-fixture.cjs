// Local-only minimal fixture for the rune-shell shared-profile check.
// No scripts, no cookies set by server, no network beyond loopback.
const http = require('node:http');
const port = Number(process.argv[2] || 18766);
const page = '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>probe</title></head><body><h1>probe</h1></body></html>';
const server = http.createServer((req, res) => {
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
  res.end(page);
});
server.listen(port, '127.0.0.1', () => console.log('fixture http://127.0.0.1:' + port + '/'));
