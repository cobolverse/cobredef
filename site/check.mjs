// node site/check.mjs _site (see harness.mjs)
import { check } from "./harness.mjs";

await check(process.argv[2] || "_site", async (page, name, assert) => {
  await page.waitForSelector("#found button");
  assert.equal(await page.locator("#views .no").count(), 2);
  await page.fill("#four", "1234");
  assert.equal(await page.locator("#views .no").count(), 1);
  await page.fill("#four", "42");

  assert.match(await page.locator("#tally").textContent(), /^2 errors and 1 warning/);
  await page.locator("#found button").nth(1).click();
  assert.equal(await page.locator("#src .maybe").getAttribute("data-l"), "32");
  assert.equal(await page.locator("#src .wrote").getAttribute("data-l"), "31");

  for (const value of ["1", "2", "3", "4", "0"]) {
    await page.selectOption("#pick", value);
    assert.match(await page.locator("#tally").textContent(), /shared bytes/);
  }
  const area = page.locator("#src textarea"), text = await area.inputValue();
  await area.fill(text.replace('MOVE "AB" TO WS-TXT', 'MOVE "0012" TO WS-TXT'));
  await page.waitForFunction(() => /^1 error and/.test(document.querySelector("#tally").textContent));
  await page.selectOption("#pick", "1");
});
