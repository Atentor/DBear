// Sign the final executable before packaging. The verifier in DBear checks
// the same 72-byte trailer and domain-separated SHA-256 digest.
import {
  createHash, createPrivateKey, createPublicKey, generateKeyPairSync,
  randomUUID, sign, verify,
} from 'node:crypto';
import {
  readFileSync, writeFileSync, closeSync, fstatSync, fsyncSync, lstatSync, openSync, readSync,
  renameSync, statSync, unlinkSync, writeSync,
} from 'node:fs';
import { dirname, join } from 'node:path';

const magic = Buffer.from('DBEARS01', 'ascii');
const domain = Buffer.from('DBear Windows x64 update v1\0', 'ascii');
const trailerSize = magic.length + 64;
const maxSize = 256 * 1024 * 1024;

// Only fixed, local messages may reach stderr. In particular, never print
// native errors from the private-key decoder, arguments or environment.
class Failure extends Error {}
function check(condition, message) {
  if (!condition) throw new Failure(message);
}

function readPublicKey() {
  const hex = process.env.DBEAR_UPDATE_PUBLIC_KEY ?? '';
  check(/^[a-f0-9]{64}$/.test(hex), 'Invalid Ed25519 public key.');
  const x = Buffer.from(hex, 'hex').toString('base64url');
  return createPublicKey({ format: 'jwk', key: { kty: 'OKP', crv: 'Ed25519', x } });
}

function readPrivateKey(publicKey) {
  const encoded = process.env.DBEAR_UPDATE_PRIVATE_KEY ?? '';
  const der = Buffer.from(encoded, 'base64');
  try {
    check(der.length && der.toString('base64') === encoded, 'Invalid private key encoding.');
    const key = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
    check(key.asymmetricKeyType === 'ed25519' && createPublicKey(key).equals(publicKey),
      'The signing key does not match the configured Ed25519 public key.');
    return key;
  } finally {
    der.fill(0);
  }
}

function testKey() {
  const dir = process.env.DBEAR_TEST_PACKAGES;
  check(dir && statSync(dir, { throwIfNoEntry: false })?.isDirectory(),
    'An existing test package directory is required.');
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const raw = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url');
  process.stdout.write(JSON.stringify({
    publicKey: raw.toString('hex'),
    privateKey: privateKey.export({ type: 'pkcs8', format: 'der' }).toString('base64'),
  }) + '\n');
}

function readExactly(fd, buffer, position) {
  for (let offset = 0; offset < buffer.length;) {
    const n = readSync(fd, buffer, offset, buffer.length - offset, position + offset);
    check(n > 0, 'Unexpected end of executable.');
    offset += n;
  }
  return buffer;
}

function writeAll(fd, bytes) {
  for (let offset = 0; offset < bytes.length;) {
    const n = writeSync(fd, bytes, offset, bytes.length - offset);
    check(n > 0, 'Could not write the signed executable.');
    offset += n;
  }
}

function processFile(path, signing) {
  const publicKey = readPublicKey();
  const key = signing ? readPrivateKey(publicKey) : null;
  check(lstatSync(path).isFile(), 'Expected a regular executable file.');
  const input = openSync(path, 'r');
  let staged;
  try {
    try {
      const before = fstatSync(input);
      const length = before.size - (signing ? 0 : trailerSize);
      check(before.isFile() && length > 0 && length + trailerSize <= maxSize,
        'Invalid executable size. Signed files must be at most 256 MiB.');
      if (length >= trailerSize) {
        const marker = readExactly(input, Buffer.alloc(magic.length), length - trailerSize);
        check(!marker.equals(magic), 'An existing signature trailer was found.');
      }
      const trailer = signing ? null : readExactly(input, Buffer.alloc(trailerSize), length);
      check(!trailer || trailer.subarray(0, magic.length).equals(magic), 'Missing signature trailer.');

      // Stage exactly the bytes we hash. Never partially append to the input
      // on an I/O failure, or replace it when the signing key is incorrect.
      let output;
      try {
        if (signing) {
          const temp = join(dirname(path), `.dbear-${randomUUID()}.tmp`);
          output = openSync(temp, 'wx', before.mode & 0o777);
          staged = temp;
        }
        const hash = createHash('sha256');
        const buffer = Buffer.allocUnsafe(128 * 1024);
        for (let at = 0; at < length; at += buffer.length) {
          const chunk = readExactly(input, buffer.subarray(0, length - at), at);
          hash.update(chunk);
          if (signing) writeAll(output, chunk);
        }
        const message = Buffer.concat([domain, hash.digest()]);
        const signature = signing ? sign(null, message, key) : trailer.subarray(magic.length);
        check(verify(null, message, publicKey, signature), 'Invalid executable signature.');
        if (signing) {
          writeAll(output, Buffer.concat([magic, signature]));
          fsyncSync(output);
        }
        const after = lstatSync(path);
        check(after.isFile() && before.dev === after.dev && before.ino === after.ino
          && before.size === after.size && before.mtimeMs === after.mtimeMs,
          'The executable changed while being processed.');
      } finally {
        if (output !== undefined) closeSync(output);
      }
    } finally {
      closeSync(input);
    }
    if (signing) {
      renameSync(staged, path);
      staged = undefined;
    }
  } finally {
    if (staged) unlinkSync(staged);
  }
}

try {
  const [command, file, ...extra] = process.argv.slice(2);
  if (command === 'test-key' && file === undefined) {
    testKey();
  } else if (command === 'sign-package') {
    const tag = process.env.DBEAR_RELEASE_TAG;
    check(/^DBear-(linux-x86_64\.AppImage|macos-(arm64|x86_64)\.dmg)$/.test(file), 'Invalid package.');
    const digest = createHash('sha256').update(readFileSync(file)).digest('hex');
    const message = Buffer.from(['DBear package v1', tag, file, digest, ''].join('\n'));
    const pub = readPublicKey();
    const signature = sign(null, message, readPrivateKey(pub));
    check(verify(null, message, pub, signature), 'Invalid package signature.');
    writeFileSync(file + '.sig', signature);
  } else {
    check((command === 'sign' || command === 'verify') && file && !extra.length,
      'Use sign <file>, verify <file> or test-key.');
    processFile(file, command === 'sign');
  }
} catch (error) {
  console.error(error instanceof Failure ? error.message : 'DBear update signature operation failed.');
  process.exitCode = 1;
}
