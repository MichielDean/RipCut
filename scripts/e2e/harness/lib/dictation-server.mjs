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
    lastUrl: null,
    healths: 0,
  };

  // the multipart `context` field a dictation upload carried (#230: the
  // client attaches where-spoken context; the T10 dev-wav beat asserts it
  // rides the wire). reqwest puts part headers (Content-Disposition with
  // `name="context"`) before the value, so scan from that name marker to
  // the header/body blank line. null when the field was honestly absent.
  const contextOf = (body) => {
    const at = (body || '').indexOf('name="context"');
    if (at < 0) return null;
    const after = body.slice(at);
    const blank = after.indexOf('\r\n\r\n');
    if (blank < 0) return null;
    return after.slice(blank + 4, after.indexOf('\r\n--', blank));
  };
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('end', () => {
      // only the transcription POST rides on lastBody: /health polls (the
      // gate pings readiness) must never clobber the wire assert state
      if (req.url === '/audio/transcriptions' || req.url.includes('/audio/transcriptions')) {
        state.lastBody = body;
        state.lastUrl = req.url;
      }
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
    contextField: () => contextOf(state.lastBody),
    stop: () => new Promise((resolve) => server.close(resolve)),
  };
}
