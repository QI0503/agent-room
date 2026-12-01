import type { PushPreviewSealer } from '../domain/push';

/**
 * 推送预览封存 v1（specs/ios-app/push.md“加密：推送预览封存 v1”），用浏览器的 WebCrypto：
 *
 * 1. 随机一把临时 P-256 密钥对；
 * 2. `Z` = ECDH(临时私钥, 手机公钥)，32 字节的 x 坐标；
 * 3. `key` = HKDF-SHA256(IKM = `Z`, salt = 临时公钥 ‖ 手机公钥, info = 标签, 32 字节)；
 * 4. 随机 12 字节 `nonce`，`ct` = AES-256-GCM(`key`, `nonce`, 明文, AAD = 标签)，带 16 字节标签；
 * 5. `v1.` + base64url(临时公钥 ‖ `nonce` ‖ `ct`)，不带 `=`。
 *
 * 公钥都是 65 字节的未压缩点。解开只有测试用：认不出版本、长度不够、临时公钥不是未压缩点、标签不对，一律当解不开。
 */
export const PUSH_PREVIEW_LABEL = 'agent-room/push-preview/v1';

const PREFIX = 'v1.';
const POINT_BYTES = 65;
const NONCE_BYTES = 12;
const TAG_BYTES = 16;
const curve = { name: 'ECDH', namedCurve: 'P-256' } as const;
const encoder = new TextEncoder();
const label = encoder.encode(PUSH_PREVIEW_LABEL);

export type PushPreviewKeyPair = {
  readonly privateKey: CryptoKey;
  /** 65 字节的未压缩点。 */
  readonly publicKey: Uint8Array<ArrayBuffer>;
};

export type SealPushPreviewOptions = {
  /** 测试向量用：给定的临时钥匙。平时每次随机一把。 */
  readonly ephemeral?: PushPreviewKeyPair;
  /** 测试向量用：给定的 12 字节 nonce。平时每次随机。 */
  readonly nonce?: Uint8Array<ArrayBuffer>;
};

export class PushPreviewKeyError extends Error {
  constructor() {
    super('推送预览公钥不是 65 字节的未压缩 P-256 点。');
    this.name = 'PushPreviewKeyError';
  }
}

export async function sealPushPreview(
  recipientPublicKey: string,
  plaintext: string,
  options: SealPushPreviewOptions = {},
): Promise<string> {
  const recipient = decodeBase64Url(recipientPublicKey);
  if (recipient?.length !== POINT_BYTES || recipient[0] !== 0x04) throw new PushPreviewKeyError();
  const recipientKey = await importPublicKey(recipient);
  const ephemeral = options.ephemeral ?? (await generateKeyPair());
  const nonce = options.nonce ?? crypto.getRandomValues(new Uint8Array(NONCE_BYTES));
  if (nonce.length !== NONCE_BYTES) throw new RangeError('nonce 要 12 字节。');
  const key = await sealingKey(
    ephemeral.privateKey,
    recipientKey,
    concat(ephemeral.publicKey, recipient),
    'encrypt',
  );
  const ciphertext = new Uint8Array(
    await crypto.subtle.encrypt(
      { name: 'AES-GCM', iv: nonce, additionalData: label, tagLength: TAG_BYTES * 8 },
      key,
      encoder.encode(plaintext),
    ),
  );
  return `${PREFIX}${encodeBase64Url(concat(ephemeral.publicKey, nonce, ciphertext))}`;
}

/** 解开一份封存的值；解不开回 null。 */
export async function openPushPreview(
  recipient: PushPreviewKeyPair,
  sealed: string,
): Promise<string | null> {
  if (!sealed.startsWith(PREFIX)) return null;
  const bytes = decodeBase64Url(sealed.slice(PREFIX.length));
  if (bytes === null || bytes.length < POINT_BYTES + NONCE_BYTES + TAG_BYTES) return null;
  const ephemeralPublic = bytes.slice(0, POINT_BYTES);
  if (ephemeralPublic[0] !== 0x04) return null;
  try {
    const key = await sealingKey(
      recipient.privateKey,
      await importPublicKey(ephemeralPublic),
      concat(ephemeralPublic, recipient.publicKey),
      'decrypt',
    );
    const plaintext = await crypto.subtle.decrypt(
      {
        name: 'AES-GCM',
        iv: bytes.slice(POINT_BYTES, POINT_BYTES + NONCE_BYTES),
        additionalData: label,
        tagLength: TAG_BYTES * 8,
      },
      key,
      bytes.slice(POINT_BYTES + NONCE_BYTES),
    );
    return new TextDecoder('utf-8', { fatal: true }).decode(plaintext);
  } catch {
    return null;
  }
}

/** 拿 32 字节的私钥标量和它的未压缩公钥造一把能做 ECDH 的私钥（测试向量里的钥匙就是这样给的）。 */
export async function importPushPreviewPrivateKey(
  scalar: Uint8Array<ArrayBuffer>,
  publicKey: Uint8Array<ArrayBuffer>,
): Promise<PushPreviewKeyPair> {
  if (scalar.length !== 32 || publicKey.length !== POINT_BYTES || publicKey[0] !== 0x04)
    throw new PushPreviewKeyError();
  const privateKey = await crypto.subtle.importKey(
    'jwk',
    {
      kty: 'EC',
      crv: 'P-256',
      d: encodeBase64Url(scalar),
      x: encodeBase64Url(publicKey.slice(1, 33)),
      y: encodeBase64Url(publicKey.slice(33, POINT_BYTES)),
      ext: false,
    },
    curve,
    false,
    ['deriveBits'],
  );
  return { privateKey, publicKey };
}

/** 平时用的封存：每次随机临时钥匙和 nonce。 */
export class WebCryptoPushPreviewSealer implements PushPreviewSealer {
  seal(previewKey: string, plaintext: string): Promise<string> {
    return sealPushPreview(previewKey, plaintext);
  }
}

async function generateKeyPair(): Promise<PushPreviewKeyPair> {
  const pair = await crypto.subtle.generateKey(curve, true, ['deriveBits']);
  const publicKey = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  return { privateKey: pair.privateKey, publicKey };
}

function importPublicKey(point: Uint8Array<ArrayBuffer>): Promise<CryptoKey> {
  return crypto.subtle.importKey('raw', point, curve, false, []);
}

async function sealingKey(
  privateKey: CryptoKey,
  peerPublicKey: CryptoKey,
  salt: Uint8Array<ArrayBuffer>,
  usage: 'encrypt' | 'decrypt',
): Promise<CryptoKey> {
  const shared = await crypto.subtle.deriveBits(
    { name: 'ECDH', public: peerPublicKey },
    privateKey,
    256,
  );
  const material = await crypto.subtle.importKey('raw', shared, 'HKDF', false, ['deriveKey']);
  return crypto.subtle.deriveKey(
    { name: 'HKDF', hash: 'SHA-256', salt, info: label },
    material,
    { name: 'AES-GCM', length: 256 },
    false,
    [usage],
  );
}

function concat(...parts: readonly Uint8Array[]): Uint8Array<ArrayBuffer> {
  const joined = new Uint8Array(parts.reduce((total, part) => total + part.length, 0));
  let offset = 0;
  for (const part of parts) {
    joined.set(part, offset);
    offset += part.length;
  }
  return joined;
}

function encodeBase64Url(bytes: Uint8Array): string {
  let binary = '';
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

/** 只认规范的 base64url（不带 `=`、末尾没有多余的位），和 Rust、iOS 的实现一样严。 */
function decodeBase64Url(value: string): Uint8Array<ArrayBuffer> | null {
  if (!/^[A-Za-z0-9_-]*$/u.test(value) || value.length % 4 === 1) return null;
  try {
    const binary = atob(value.replaceAll('-', '+').replaceAll('_', '/'));
    const bytes = Uint8Array.from(binary, (character) => character.charCodeAt(0));
    return encodeBase64Url(bytes) === value ? bytes : null;
  } catch {
    return null;
  }
}
