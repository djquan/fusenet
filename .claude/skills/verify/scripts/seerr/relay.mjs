// Joins sockets, so that a container with no network reaches the fakes of a run and nothing else.
// Seerr's container has a loopback of its own and no other interface; a directory of Unix sockets,
// which it and the host both see, is its one way to anything.
//
//   node relay.mjs FROM=TO...   FROM and TO are each /a/socket.sock or HOST:PORT
//
// tls:HOST:PORT as FROM takes TLS with $RELAY_CERT and $RELAY_KEY, and hands on what is inside.
// Prints `relaying` once every FROM listens.
import { readFileSync, rmSync } from 'node:fs';
import net from 'node:net';
import tls from 'node:tls';

const place = (text) => {
  if (text.startsWith('/')) return { path: text };
  const at = text.lastIndexOf(':');
  return { host: text.slice(0, at), port: Number(text.slice(at + 1)) };
};

const listening = process.argv.slice(2).map((pair) => {
  const [from, to] = pair.split('=');
  const secure = from.startsWith('tls:');
  const target = place(to);
  const join = (client) => {
    const server = net.connect(target);
    client.pipe(server).pipe(client);
    client.on('error', () => server.destroy());
    server.on('error', () => client.destroy());
    client.on('close', () => server.destroy());
    server.on('close', () => client.destroy());
  };
  const relay = secure
    ? tls.createServer({ cert: readFileSync(process.env.RELAY_CERT), key: readFileSync(process.env.RELAY_KEY) }, join)
    : net.createServer(join);
  if (secure) relay.on('tlsClientError', (error) => console.error(`${from}: ${error.message}`));
  const source = place(from.replace(/^tls:/, ''));
  if (source.path) rmSync(source.path, { force: true });
  return new Promise((resolve, reject) => {
    relay.on('error', reject);
    relay.listen(source, resolve);
  });
});
await Promise.all(listening);
console.log('relaying');
