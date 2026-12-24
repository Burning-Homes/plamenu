// Loopback only. Use with two disposable copies of the benchmark seed.
// Each test runs in a fresh browser context. No response or request logging.
import http from 'node:http';

const port = Number(process.argv[2]);
if (![8502, 8504].includes(port)) throw Error('Expected 8502 (control) or 8504 (candidate)');
const name = 'search.plamenu.local';
const origin = 'https://' + name;
const local = 'http://search.localhost:' + port;
http.createServer((req, res) => {
  if (req.headers.host !== 'search.localhost:' + port || !req.url.startsWith('/')) {
    res.writeHead(403).end();
    return;
  }
  const headers = {...req.headers, host:name};
  delete headers['accept-encoding'];
  if (headers.origin === local) headers.origin = origin;
  if (headers.referer?.startsWith(local + '/')) headers.referer = headers.referer.replace(local, origin);
  const proxy = http.request({
    host:'127.0.0.1', port:port - 1, method:req.method, path:req.url, headers,
  }, response => {
    const h = response.headers;
    if (h.location?.startsWith(origin + '/')) h.location = h.location.slice(origin.length);
    if (h['content-type']?.includes('text/html') && !h['content-encoding']) {
      let body = '';
      response.setEncoding('utf8');
      response.on('data', part => { body += part; });
      response.on('end', () => {
        delete h['content-length'];
        res.writeHead(response.statusCode, h);
        res.end(body.replaceAll(origin + '/', '/'));
      });
      return;
    }
    res.writeHead(response.statusCode, h);
    response.pipe(res);
    res.on('close', () => response.destroy());
  });
  proxy.on('error', () => {
    if (!res.headersSent) res.writeHead(502);
    res.end();
  });
  req.pipe(proxy);
}).listen(port, '127.0.0.1');
