// The example for browsers, as it was built and while it is developed: a list that is still there after
// the page was loaded again.
const { spawn } = require('node:child_process');
const assert = require('node:assert'), fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const { createRequire } = require('node:module');
const { chromium, webkit } = createRequire(`${process.env.PLAYWRIGHT_DIR}/`)('playwright');

const app = process.argv[2];
(async () => {
  for (const [mode, port] of [['preview', 4531], ['dev', 4532]]) {
    const args = mode === 'dev' ? [] : ['preview'];
    const server = spawn('node_modules/.bin/vite', [...args, '--port', String(port), '--strictPort'], { cwd: app, stdio: ['ignore', 'pipe', 'inherit'] });
    try {
      await new Promise((ready, failed) => {
        server.stdout.on('data', (d) => String(d).includes('localhost') && ready());
        server.on('exit', () => failed(new Error('vite ended')));
      });
      for (const kind of [chromium, webkit]) {
        // WebKit has no private files in a private window.
        const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'mindoodb-try-'));
        const browser = await kind.launchPersistentContext(profile, { viewport: { width: 760, height: 520 } });
        try {
          const page = await browser.newPage();
          page.on('pageerror', (e) => console.error(kind.name(), e.message));
          page.on('console', (m) => m.type() === 'error' && console.error(kind.name(), m.text()));
          page.setDefaultTimeout(15_000);
          // WebKit keeps these files outside of the profile, from one run to the next.
          await page.route('**/empty', (r) => r.fulfill({ contentType: 'text/html', body: '' }));
          await page.goto(`http://localhost:${port}/empty`);
          await page.evaluate(async () => (await navigator.storage.getDirectory()).removeEntry('mindoodb', { recursive: true }).catch(() => {}));
          await page.goto(`http://localhost:${port}/`);
          await page.getByLabel('Your name').fill('Anna Smith');
          await page.getByLabel('A new password').fill('secret');
          await page.getByRole('button', { name: 'Start' }).click();
          for (const title of ['Milk', 'Bread']) {
            await page.getByPlaceholder('What do we need?').fill(title);
            await page.getByRole('button', { name: 'Add' }).click();
            await page.getByText(title, { exact: true }).waitFor();
          }
          await page.getByRole('checkbox', { name: 'Bread' }).click();
          await page.locator('li.done').waitFor();
          await page.reload();
          await page.getByLabel('Password').fill('secret');
          await page.getByRole('button', { name: 'Open' }).click();
          await page.locator('li.done').waitFor();
          assert.deepEqual(await page.locator('li span').allTextContents(), ['Milk', 'Bread']);
          if (process.env.SCREENSHOT && mode === 'preview') await page.screenshot({ path: `${process.env.SCREENSHOT}-${kind.name()}.png` });
          console.log(mode, kind.name(), 'fine');
        } catch (e) {
          for (const page of browser.pages()) console.error(mode, kind.name(), 'shows:', await page.innerText('body'));
          throw e;
        } finally {
          await browser.close();
          fs.rmSync(profile, { recursive: true, force: true });
        }
      }
    } finally {
      server.removeAllListeners('exit');
      server.kill();
    }
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
