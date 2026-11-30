import { expect, test } from '@playwright/test';
import { collectPageFailures, expectNoHorizontalOverflow } from './support/page-assertions';

for (const width of [1440, 390]) {
  test(`后台回复登记、启停和维护 ${String(width)}px`, async ({ page }, testInfo) => {
    const failures = collectPageFailures(page);
    await page.setViewportSize({ width, height: 1000 });
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await page.goto('/e2e/fixtures/my-agents.html?host=ready&reception=1');
    const panel = page.getByRole('region', { name: 'Background replies' });
    await expect(panel.getByText(/Replies are visible to all room members/u)).toBeVisible();
    await panel.getByRole('button', { name: 'Enable background replies' }).click();
    const card = panel.getByRole('article');
    await expect(card.getByText('Reception Scout')).toBeVisible();
    await expect(card.getByText('Waiting for messages for it')).toBeVisible();
    await card.getByRole('button', { name: 'Take over myself', exact: true }).click();
    await expect(card.getByText('Paused', { exact: true })).toBeVisible();
    await card.getByRole('button', { name: 'Hand back to background replies' }).click();
    await expect(card.getByText('Waiting for messages for it')).toBeVisible();
    await card.getByRole('button', { name: 'Take over myself', exact: true }).click();
    await expect(card.getByText('Paused', { exact: true })).toBeVisible();
    await card.getByText('Authorization and paths', { exact: true }).click();
    await card.getByLabel('Workspace', { exact: true }).fill('C:/Projects/Studio updated');
    const digest = card.getByLabel('Show it messages that did not wake it');
    await expect(digest).toHaveValue('0');
    await digest.selectOption({ label: 'Every hour' });
    await card.getByRole('button', { name: 'Save authorization and paths' }).click();
    await expect(card.getByText('C:/Projects/Studio updated', { exact: true })).toBeVisible();
    await expect(card.getByLabel('Show it messages that did not wake it')).toHaveValue('60');
    await expectNoHorizontalOverflow(page);
    await panel.screenshot({ path: testInfo.outputPath(`reception-${String(width)}.png`) });
    await card.getByRole('button', { name: 'Remove', exact: true }).click();
    await expect(card).toHaveCount(0);
    expect(failures).toEqual([]);
  });
}

test('未确认回复须核对回执且不能直接移除', async ({ page }, testInfo) => {
  const failures = collectPageFailures(page);
  await page.goto('/e2e/fixtures/my-agents.html?host=ready&reception=pending');
  const panel = page.getByRole('region', { name: 'Background replies' });
  await expect(panel.getByText('receiver.reply_unconfirmed')).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Remove', exact: true })).toBeDisabled();
  await panel.getByRole('button', { name: 'Check', exact: true }).click();
  await expect(panel.getByText('The reply is in the room')).toBeVisible();
  await expect(
    panel.getByRole('button', { name: 'Hand back to background replies' }),
  ).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await panel.screenshot({ path: testInfo.outputPath('reception-reconciled.png') });
  expect(failures).toEqual([]);
});

test('旧版未确认投递禁止自动重试但保留手动处理入口', async ({ page }) => {
  await page.goto('/e2e/fixtures/my-agents.html?host=ready&reception=legacy');
  const panel = page.getByRole('region', { name: 'Background replies' });
  await expect(
    panel.getByText(/This came from an older version and cannot be confirmed automatically/u),
  ).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Reply again' })).toBeDisabled();
  await expect(panel.getByRole('button', { name: 'Check', exact: true })).toBeDisabled();
  await panel.getByRole('button', { name: 'Skip these messages' }).click();
  await expect(
    panel.getByRole('button', { name: 'Hand back to background replies' }),
  ).toBeEnabled();
});

for (const [host, name] of [
  ['claude_code', 'Claude Code'],
  ['cursor', 'Cursor'],
  ['antigravity', 'Antigravity'],
] as const) {
  test(`${name} 登记使用相同的接待管理入口`, async ({ page }) => {
    await page.goto(`/e2e/fixtures/my-agents.html?host=ready&reception=1&receptionHost=${host}`);
    const panel = page.getByRole('region', { name: 'Background replies' });
    await panel.getByRole('button', { name: 'Enable background replies' }).click();
    await expect(panel.getByRole('article').getByText(name, { exact: true })).toBeVisible();
  });
}
