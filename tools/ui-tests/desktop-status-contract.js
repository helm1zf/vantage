// Exercise the real UI with synthetic Tauri responses and events. No Claude process or system task is started.
const assert = require('node:assert/strict');
const {launch} = require('./harness');

const signedOut = {installed:true, logged_in:false};
const ready = {...signedOut, logged_in:true, state:'ready', detail:''};
const offline = {supported:true, registered:false, time:'07:00'};
const openNova = page => page.evaluate(() => dockOpen('nova'));
const openReport = page => page.click('nav a[data-view="laporan"]');
const button = (page, action) => page.locator(`.nwin[data-nwin="nova"] [data-nw="${action}"]`);
const composer = page => page.locator('.nwin[data-nwin="nova"] .nw-ta');
const schedule = page => page.locator('#lpSched');
const toggle = page => schedule(page).getByRole('switch');
let passed = 0;
let failed = 0;

async function scenario(name, extra, run) {
  const {p, b, errs} = await launch({reports:false, extra});
  p.setDefaultTimeout(2500);
  try {
    await run(p);
    assert.deepEqual(errs, []);
    console.log(`PASS ${name}`);
    passed++;
  } catch (error) {
    console.log(`FAIL ${name} | ${error.message.split('\n')[0]}`);
    failed++;
  } finally {
    await b.close();
  }
}

async function expectLoginExit(page, code, status) {
  const handled = await page.evaluate(({code, status}) => {
    __extra.nova_status = status;
    if (!__h['nova-login-done']) return false;
    const attemptId = __calls.filter(c => c.cmd === 'nova_login').at(-1)?.args?.attemptId;
    __h['nova-login-done']({payload:{code, attemptId}});
    return true;
  }, {code, status});
  assert.ok(handled, 'UI does not handle nova-login-done');
}

(async () => {
  await scenario('legacy Nova status can sign in and refresh by hand', {nova_status:signedOut}, async page => {
    await openNova(page);
    await button(page, 'login').click();
    await page.evaluate(() => { __extra.nova_status = {installed:true, logged_in:true}; });
    await button(page, 'recheck').click();
    await composer(page).waitFor();
  });

  for (const [state, detail] of [
    ['blocked', 'Claude Code could not be started.'],
    ['check_failed', 'The sign-in check took too long.'],
  ]) {
    await scenario(`${state} is distinct from being signed out or missing`, {nova_status:{...signedOut, state, detail}}, async page => {
      await openNova(page);
      const pane = page.locator('.nwin[data-nwin="nova"]');
      await pane.getByRole('button', {name:/check again|try again|retry/i}).waitFor();
      assert.equal(await button(page, 'login').isVisible(), false);
      assert.equal(await button(page, 'install').isVisible(), false);
      await page.evaluate(status => { __extra.nova_status = status; }, ready);
      await pane.getByRole('button', {name:/check again|try again|retry/i}).click();
      await composer(page).waitFor();
    });
  }

  await scenario('cancelled login is immediately retryable and sign-in resumes once', {
    nova_status:{...signedOut, state:'not_logged_in', detail:'Claude Code is not signed in yet.'},
  }, async page => {
    await page.clock.install();
    await openReport(page);
    await page.click('#btnLpRun');
    await page.waitForFunction(() => __calls.filter(c => c.cmd === 'nova_status').length >= 2);
    await page.click('nav a[data-view="dash"]');
    await openNova(page);
    await button(page, 'login').click();
    await expectLoginExit(page, 1, {...signedOut, state:'not_logged_in', detail:'Claude Code is not signed in yet.'});
    await page.waitForFunction(() => /cancel|not signed in|sign.in.*again/i.test(document.getElementById('toastMsg').textContent));
    assert.equal(await page.evaluate(() => __calls.filter(c => c.cmd === 'nova_send').length), 0);
    await button(page, 'login').click();
    await expectLoginExit(page, 0, ready);
    await page.waitForFunction(() => __calls.some(c => c.cmd === 'nova_send'));
    await expectLoginExit(page, 0, ready);
    await page.clock.fastForward(10_000);
    const calls = await page.evaluate(() => __calls.filter(c => c.cmd === 'nova_send').map(c => [c.args.thread, c.args.agent]));
    assert.deepEqual(calls, [['lamaran', 'sinta']]);
  });

  await scenario('legacy schedule accepts a confirmed enable without added fields', {
    sched_status:{...offline, registered:true}, sched_set:{...offline, registered:false},
  }, async page => {
    await openReport(page);
    await toggle(page).waitFor();
    assert.equal(await toggle(page).getAttribute('aria-checked'), 'true');
    await page.evaluate(() => { __extra.sched_status = {...__extra.sched_status, registered:false}; });
    await toggle(page).click();
    await page.waitForFunction(() => document.querySelector('#lpSched [role="switch"]')?.getAttribute('aria-checked') === 'false');
    await page.evaluate(() => {
      __extra.sched_status = {...__extra.sched_status, registered:true};
      __extra.sched_set = __extra.sched_status;
    });
    await toggle(page).click();
    await page.waitForFunction(() => document.querySelector('#lpSched [role="switch"]')?.getAttribute('aria-checked') === 'true');
    assert.equal(await page.evaluate(() => __prefs.sched?.on), true);
  });

  const refusal = {...offline, time:'07:40', next:1999999999, reason:'The system refused the daily task.', can_retry:true, last_denied:[]};
  await scenario('resolved schedule refusal retains time and allows a later enable', {
    sched_status:refusal, sched_set:refusal,
  }, async page => {
    await openReport(page);
    await toggle(page).click();
    await page.waitForFunction(() => __calls.some(c => c.cmd === 'sched_set'));
    assert.equal(await schedule(page).locator('input[type="time"]').inputValue(), '07:40');
    assert.equal(await toggle(page).getAttribute('aria-checked'), 'false');
    assert.doesNotMatch(await schedule(page).innerText(), /\bNext\s*:/i);
    assert.notEqual(await page.evaluate(() => __prefs.sched?.on), true, 'refusal was saved as enabled');
    await page.waitForFunction(() => /refused|could not|failed/i.test(document.getElementById('lpSched').innerText + document.getElementById('toastMsg').textContent));
    await page.evaluate(() => {
      __extra.sched_status = {...__extra.sched_status, registered:true, reason:'', can_retry:false};
      __extra.sched_set = __extra.sched_status;
    });
    await schedule(page).getByRole('button', {name:'Try again', exact:true}).click();
    await page.waitForFunction(() => document.querySelector('#lpSched [role="switch"]')?.getAttribute('aria-checked') === 'true');
    assert.equal(await page.evaluate(() => __prefs.sched?.on), true);
    assert.deepEqual(await page.evaluate(() => __calls.filter(c => c.cmd === 'sched_set').map(c => c.args.time)), ['07:40', '07:40']);
  });

  const kept = {...offline, registered:true, time:'07:00'};
  await scenario('refused time change keeps the confirmed time and shows the reason', {
    sched_status:kept,
    sched_set:{...kept, reason:'The new time could not be set. The previous time still runs.', can_retry:true},
  }, async page => {
    await openReport(page);
    await toggle(page).waitFor();
    await schedule(page).locator('input[type="time"]').fill('08:15');
    await page.waitForFunction(() => __calls.some(c => c.cmd === 'sched_set' && c.args.time === '08:15'));
    assert.equal(await toggle(page).getAttribute('aria-checked'), 'true');
    assert.notEqual(await page.evaluate(() => __prefs.sched?.time), '08:15', 'refused time was saved as the active preference');
    await schedule(page).getByText(/previous time|could not/i).waitFor();
    assert.equal(await schedule(page).locator('input[type="time"]').inputValue(), '07:00');
  });
  console.log(`Desktop status contract: ${passed} passed, ${failed} failed`);
  process.exitCode = failed ? 1 : 0;
})().catch(error => { console.error(error); process.exitCode = 2; });
