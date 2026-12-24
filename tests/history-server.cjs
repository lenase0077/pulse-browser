// Local-only fixture server for the history smoke test.
const http = require('node:http');

const fixture = `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Pulse history fixture</title></head>
<body><h1>Pulse history fixture</h1></body>
</html>`;

const requests = [];

const port = Number(process.argv[2]) || 18814;

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1');
  requests.push(url.pathname + url.search);

  if (url.pathname === '/events') {
    res.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
    return res.end(JSON.stringify(requests));
  }

  if (url.pathname === '/slow') {
    setTimeout(() => {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
      res.end(fixture);
    }, 2000);
    return;
  }

  if (url.pathname === '/slow-redirect') {
    setTimeout(() => {
      res.writeHead(302, { Location: '/landed?q=redirected' });
      res.end();
    }, 2000);
    return;
  }

  if (url.pathname === '/landed') {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    return res.end(fixture);
  }

  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
  res.end(fixture);
});

server.listen(port, '127.0.0.1', () => {
  console.log(`History fixture: http://127.0.0.1:${port}/`);
});
