// dictation-server.mjs — the dictation beat-server stub: /health and a
// multipart /audio/transcriptions that always answers with one
// deterministic transcript. The pill and dictation scenarios need a
// server whose behavior never drifts and that CI runners can reach, so
// the suite carries its own instead of pointing at the LAN deployment.
// The last request's body rides on the handle for wire-shape asserts.

import http from 'node:http';

export async function startDictationServer({ transcript } = {}) {
  const state = {
    transcript: transcript ?? 'e2e dictated transcript from the stub server',
    requests: 0,
    lastBody: null,
    healths: 0,
  };
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('end', () => {
      state.lastBody = body;
      if (req.url === '/health') {
        state.healths += 1;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ status: 'ok', model: 'stub', ready: true }));
        return;
      }
      if (req.url === '/audio/transcriptions' && req.method === 'POST') {
        state.requests += 1;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ text: state.transcript }));
        return;
      }
      if (req.url === '/models') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ data: [{ id: 'stub' }] }));
        return;
      }
      res.writeHead(404, { 'content-type': 'text/plain' });
      res.end('not found');
    });
  });
  await new Promise((resolve) => {
    server.listen(0, '127.0.0.1', resolve);
  });
  const port = server.address().port;
  return {
    port,
    // the endpoint string the app's RIPCUT_DICTATION_ENDPOINT wants
    endpoint: `http://127.0.0.1:${port}`,
    transcript: state.transcript,
    requestCount: () => state.requests,
    healthCount: () => state.healths,
    lastBody: () => state.lastBody,
    stop: () => new Promise((resolve) => server.close(resolve)),
  };
}
