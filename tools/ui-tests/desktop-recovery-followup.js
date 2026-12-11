// Simulated Tauri only. The clipboard payload, Claude responses, and OS task state are synthetic.
const assert = require('node:assert/strict');
const {launch} = require('./harness');

let failures = 0;
async function check(name, extra, run) {
  const {p, b, errs} = await launch({reports:false, extra});
  p.setDefaultTimeout(2500);
  try {
    await run(p);
    assert.deepEqual(errs, []);
    console.log(`PASS ${name}`);
  } catch (error) {
    failures++;
    console.log(`FAIL ${name} | ${error.message.split('\n')[0]}`);
  } finally {
    await b.close();
  }
}

(async () => {
  const active = {supported:true, registered:true, time:'07:00'};
  await check('Retry attempts the time the OS refused, while the old time still runs', {
    sched_status:active,
    sched_set:{...active, reason:'The previous time still runs.', can_retry:true},
  }, async page => {
    await page.click('nav a[data-view="laporan"]');
    const schedule = page.locator('#lpSched');
    const time = schedule.locator('input[type="time"]');
    await time.fill('08:15');
    const retry = schedule.getByRole('button', {name:'Try again', exact:true});
    await retry.waitFor();
    assert.equal(await schedule.getByRole('switch').getAttribute('aria-checked'), 'true');
    assert.equal(await time.inputValue(), '07:00');
    assert.equal(await page.evaluate(() => __prefs.sched.time), '07:00');
    console.log('PASS The active schedule and preference stay at 07:00 after refusal of 08:15.');
    await retry.click();
    await page.waitForFunction(() => __calls.filter(c => c.cmd === 'sched_set').length === 2);
    const times = await page.evaluate(() => __calls.filter(c => c.cmd === 'sched_set').map(c => c.args.time));
    assert.equal(times[1], '08:15', `Retry sent ${times[1]} instead of the refused 08:15`);
  });

  const file = 'qa-attachment.png';
  const draft = 'QA synthetic draft for retry';
  await check('Draft and attachment survive launch failure, with one saved user message after retry', {
    nova_send:{__throw:'Permission denied (os error 13)'}, chat_paste:file,
  }, async page => {
    await page.evaluate(() => dockOpen('nova'));
    const chat = page.locator('.nwin[data-nwin="nova"]');
    const composer = chat.locator('.nw-ta');
    await composer.fill(draft);
    await composer.evaluate((field, name) => {
      const data = new DataTransfer();
      data.items.add(new File(['QA only'], name, {type:'image/png'}));
      field.dispatchEvent(new ClipboardEvent('paste', {bubbles:true, cancelable:true, clipboardData:data}));
    }, file);
    const chip = chat.locator('.nw-in .wa-chip').getByText(file);
    await chip.waitFor();
    const send = chat.locator('[data-nw="send"]');
    await send.click();
    await chat.locator('.wa-err').getByText(/permission denied/i).waitFor();
    assert.equal(await composer.inputValue(), draft);
    await chip.waitFor();
    console.log('PASS Draft and attachment are visible again after the process fails to start.');
    await page.evaluate(() => { delete __extra.nova_send; });
    await send.click();
    await page.waitForFunction(() => __calls.filter(c => c.cmd === 'nova_send').length === 2);
    const {requests, saved} = await page.evaluate(() => ({
      requests:__calls.filter(c => c.cmd === 'nova_send').map(c => c.args.text),
      saved:__calls.filter(c => c.cmd === 'nova_chat_append' && c.args.chat === 'nova' && c.args.msg.role === 'user').map(c => c.args.msg),
    }));
    assert.equal(requests[0], requests[1]);
    assert.ok(requests[1].includes(file));
    assert.equal(saved.length, 1, `Retry saved ${saved.length} copies of the user's message`);
  });

  const signedOut = {installed:true, logged_in:false, state:'not_logged_in'};
  await check('An old login exit does not stop the next login attempt', {nova_status:signedOut}, async page => {
    await page.clock.install();
    await page.click('nav a[data-view="laporan"]');
    await page.click('#btnLpRun');
    const login = page.locator('#btnLpSignIn');
    await login.click();
    await page.clock.fastForward(6 * 60 * 1000);
    await page.waitForFunction(() => /not signed in/i.test(document.getElementById('toastMsg').textContent));
    await login.click();
    await page.waitForFunction(() => __calls.filter(c => c.cmd === 'nova_login').length === 2);
    const ids = await page.evaluate(() => __calls.filter(c => c.cmd === 'nova_login').map(c => c.args?.attemptId));
    assert.ok(ids[0] && ids[1] && ids[0] !== ids[1]);
    await page.evaluate(attemptId => __h['nova-login-done']({payload:{code:1, attemptId}}), ids[0]);
    await page.evaluate(attemptId => {
      __extra.nova_status = {installed:true, logged_in:true, state:'ready', detail:''};
      __h['nova-login-done']({payload:{code:0, attemptId}});
    }, ids[1]);
    await page.clock.fastForward(10_000);
    const sends = await page.evaluate(() => __calls.filter(c => c.cmd === 'nova_send').length);
    assert.equal(sends, 1, `Expected one search after the second login, got ${sends}`);
  });

  process.exitCode = failures ? 1 : 0;
})().catch(error => { console.error(error); process.exitCode = 2; });
