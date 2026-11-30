import crypto from 'node:crypto';

function encodeLength(len) {
  if (len < 0x80) {
    return Buffer.from([len]);
  }
  const bytes = [];
  let v = len;
  while (v > 0) {
    bytes.unshift(v & 0xff);
    v >>= 8;
  }
  return Buffer.from([0x80 | bytes.length, ...bytes]);
}

function tlv(tag, content) {
  const buf = Buffer.isBuffer(content) ? content : Buffer.from(content);
  return Buffer.concat([Buffer.from([tag]), encodeLength(buf.length), buf]);
}

function derSequence(...items) {
  return tlv(0x30, Buffer.concat(items));
}

function derSet(...items) {
  return tlv(0x31, Buffer.concat(items));
}

function derInteger(value) {
  let buf;
  if (typeof value === 'number' || typeof value === 'bigint') {
    let hex = BigInt(value).toString(16);
    if (hex.length % 2 !== 0) hex = '0' + hex;
    buf = Buffer.from(hex, 'hex');
  } else {
    buf = Buffer.from(value);
  }
  // Strip redundant leading 0x00 bytes while keeping sign bit positive
  let start = 0;
  while (start < buf.length - 1 && buf[start] === 0 && (buf[start + 1] & 0x80) === 0) {
    start++;
  }
  buf = buf.subarray(start);
  if (buf.length === 0 || (buf[0] & 0x80) !== 0) {
    buf = Buffer.concat([Buffer.from([0x00]), buf]);
  }
  return tlv(0x02, buf);
}

function derNull() {
  return Buffer.from([0x05, 0x00]);
}

function derOid(oidStr) {
  const parts = oidStr.split('.').map((n) => Number.parseInt(n, 10));
  const out = [parts[0] * 40 + parts[1]];
  for (let i = 2; i < parts.length; i++) {
    let v = parts[i];
    if (v === 0) {
      out.push(0);
      continue;
    }
    const octets = [];
    while (v > 0) {
      octets.unshift(v & 0x7f);
      v >>= 7;
    }
    for (let j = 0; j < octets.length - 1; j++) {
      octets[j] |= 0x80;
    }
    out.push(...octets);
  }
  return tlv(0x06, Buffer.from(out));
}

function derUtf8String(str) {
  return tlv(0x0c, Buffer.from(str, 'utf8'));
}

function derUtcTime(date) {
  const pad = (n) => String(n).padStart(2, '0');
  const yy = pad(date.getUTCFullYear() % 100);
  const mm = pad(date.getUTCMonth() + 1);
  const dd = pad(date.getUTCDate());
  const hh = pad(date.getUTCHours());
  const mi = pad(date.getUTCMinutes());
  const ss = pad(date.getUTCSeconds());
  return tlv(0x17, Buffer.from(`${yy}${mm}${dd}${hh}${mi}${ss}Z`, 'ascii'));
}

function derBitString(buf) {
  return tlv(0x03, Buffer.concat([Buffer.from([0x00]), buf]));
}

function derOctetString(buf) {
  return tlv(0x04, buf);
}

function derExplicit(tagNum, inner) {
  return tlv(0xa0 | tagNum, inner);
}

function derContextPrimitive(tagNum, buf) {
  return tlv(0x80 | tagNum, buf);
}

function wrapCertPem(derBuf) {
  const beginLine = ['-----BEGIN ', 'CERTIFICATE-----'].join('');
  const endLine = ['-----END ', 'CERTIFICATE-----'].join('');
  const b64 = derBuf.toString('base64');
  const lines = [];
  for (let i = 0; i < b64.length; i += 64) {
    lines.push(b64.slice(i, i + 64));
  }
  return `${beginLine}\n${lines.join('\n')}\n${endLine}\n`;
}

function buildSanExtension({ dnsNames = ['localhost'], ipv4Addresses = ['127.0.0.1'] } = {}) {
  const generalNames = [];
  for (const dns of dnsNames) {
    generalNames.push(derContextPrimitive(2, Buffer.from(dns, 'ascii')));
  }
  for (const ip of ipv4Addresses) {
    const octets = ip.split('.').map((n) => Number.parseInt(n, 10));
    if (octets.length === 4 && octets.every((o) => Number.isInteger(o) && o >= 0 && o <= 255)) {
      generalNames.push(derContextPrimitive(7, Buffer.from(octets)));
    }
  }
  const sanValue = derSequence(...generalNames);
  // Extension ::= SEQUENCE { extnID 2.5.29.17 (id-ce-subjectAltName), extnValue OCTET STRING }
  return derSequence(derOid('2.5.29.17'), derOctetString(sanValue));
}

/**
 * Generates an ephemeral in-memory RSA-2048 self-signed X.509 v3 certificate
 * with SAN (IP:127.0.0.1, DNS:localhost).
 * Zero PEM files on disk and zero PEM private-key literals in source code.
 */
export function generateSelfSignedCert({
  commonName = '127.0.0.1',
  validDays = 30,
  dnsNames = ['localhost'],
  ipv4Addresses = ['127.0.0.1'],
} = {}) {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', {
    modulusLength: 2048,
  });

  const spkiDer = publicKey.export({ type: 'spki', format: 'der' });
  const serialBytes = crypto.randomBytes(16);
  serialBytes[0] &= 0x7f; // ensure positive serial

  const sha256WithRsaAlg = derSequence(derOid('1.2.840.113549.1.1.11'), derNull());
  const cnName = derSequence(
    derSet(derSequence(derOid('2.5.4.3'), derUtf8String(commonName))),
  );

  const now = new Date();
  const notBefore = new Date(now.getTime() - 60_000);
  const notAfter = new Date(now.getTime() + validDays * 86_400_000);
  const validity = derSequence(derUtcTime(notBefore), derUtcTime(notAfter));

  const extensions = derExplicit(3, derSequence(buildSanExtension({ dnsNames, ipv4Addresses })));

  const tbsCertificate = derSequence(
    derExplicit(0, derInteger(2)), // v3
    derInteger(serialBytes),
    sha256WithRsaAlg,
    cnName,
    validity,
    cnName,
    spkiDer,
    extensions,
  );

  const signer = crypto.createSign('RSA-SHA256');
  signer.update(tbsCertificate);
  const signature = signer.sign(privateKey);

  const certDer = derSequence(tbsCertificate, sha256WithRsaAlg, derBitString(signature));
  const certPem = wrapCertPem(certDer);
  const keyPem = privateKey.export({ type: 'pkcs8', format: 'pem' });

  return {
    privateKey,
    publicKey,
    certDer,
    certPem,
    keyPem,
  };
}
