import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';
import { z } from 'zod';

import {
  importPushPreviewPrivateKey,
  openPushPreview,
  PUSH_PREVIEW_LABEL,
  PushPreviewKeyError,
  sealPushPreview,
  WebCryptoPushPreviewSealer,
} from './push-preview-crypto';

const fixtureSchema = z.object({
  label: z.string(),
  recipient: z.object({ privateKey: z.string(), publicKey: z.string() }),
  cases: z
    .array(
      z.object({
        name: z.string(),
        ephemeralPrivateKey: z.string(),
        ephemeralPublicKey: z.string(),
        nonce: z.string(),
        plaintext: z.string(),
        sealed: z.string(),
      }),
    )
    .min(1),
  tampered: z.array(z.object({ name: z.string(), sealed: z.string() })).min(1),
});

// 测试向量和 Rust、iOS 共用（specs/ios-app/push.md“加密：推送预览封存 v1”）。
const fixture = fixtureSchema.parse(
  JSON.parse(
    readFileSync(
      fileURLToPath(
        new URL(
          '../../../../../../packages/protocol/fixtures/push-preview-v1.json',
          import.meta.url,
        ),
      ),
      'utf8',
    ),
  ),
);

function hex(value: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(value.match(/../gu) ?? [], (pair) => Number.parseInt(pair, 16));
}

function base64Url(value: string): Uint8Array<ArrayBuffer> {
  return Uint8Array.from(atob(value.replaceAll('-', '+').replaceAll('_', '/')), (character) =>
    character.charCodeAt(0),
  );
}

function recipient() {
  return importPushPreviewPrivateKey(
    hex(fixture.recipient.privateKey),
    base64Url(fixture.recipient.publicKey),
  );
}

describe('推送预览封存 v1', () => {
  it('标签和测试向量里的一样', () => {
    expect(fixture.label).toBe(PUSH_PREVIEW_LABEL);
  });

  it.each(fixture.cases)('解得开测试向量：$name', async (vector) => {
    expect(await openPushPreview(await recipient(), vector.sealed)).toBe(vector.plaintext);
  });

  it.each(fixture.cases)('给同样的临时钥匙和 nonce 封出一模一样的值：$name', async (vector) => {
    const ephemeral = await importPushPreviewPrivateKey(
      hex(vector.ephemeralPrivateKey),
      base64Url(vector.ephemeralPublicKey),
    );
    expect(
      await sealPushPreview(fixture.recipient.publicKey, vector.plaintext, {
        ephemeral,
        nonce: hex(vector.nonce),
      }),
    ).toBe(vector.sealed);
  });

  it.each(fixture.tampered)('改过的一律解不开：$name', async (vector) => {
    expect(await openPushPreview(await recipient(), vector.sealed)).toBeNull();
  });

  it('不规范的 base64url、少了前缀也解不开', async () => {
    const sealed = fixture.cases[0]?.sealed ?? '';
    const keys = await recipient();
    expect(await openPushPreview(keys, sealed.slice(3))).toBeNull();
    expect(await openPushPreview(keys, `${sealed}=`)).toBeNull();
    expect(await openPushPreview(keys, sealed.replace('v1.B', 'v1.+'))).toBeNull();
  });

  it('平时每次随机临时钥匙和 nonce，手机照样解得开', async () => {
    const sealer = new WebCryptoPushPreviewSealer();
    const plaintext = '{"v":1,"eventId":"$e","text":"你好"}';
    const first = await sealer.seal(fixture.recipient.publicKey, plaintext);
    const second = await sealer.seal(fixture.recipient.publicKey, plaintext);
    expect(first).toMatch(/^v1\.[A-Za-z0-9_-]+$/u);
    expect(first).not.toBe(second);
    expect(await openPushPreview(await recipient(), first)).toBe(plaintext);
    expect(await openPushPreview(await recipient(), second)).toBe(plaintext);
  });

  it('手机的公钥不是 65 字节的未压缩点就不封', async () => {
    const compressed = fixture.recipient.publicKey.replace(/^B/u, 'A');
    await expect(sealPushPreview(compressed, 'x')).rejects.toBeInstanceOf(PushPreviewKeyError);
    await expect(sealPushPreview('BAAA', 'x')).rejects.toBeInstanceOf(PushPreviewKeyError);
    await expect(sealPushPreview('not base64!', 'x')).rejects.toBeInstanceOf(PushPreviewKeyError);
  });
});
