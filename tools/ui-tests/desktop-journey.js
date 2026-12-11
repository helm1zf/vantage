// Independent QA. The real UI calls a simulated backend. No account, CLI, or OS scheduler is used.
const assert = require('node:assert/strict');
const {launch} = require('./harness');
const ready = {installed:true, logged_in:true};
const signedOut = {installed:true, logged_in:false};
const offlineSchedule = {supported:true, registered:false, time:'07:00'};
const viewport = {width:1180, height:880};
const selectChat = (p, id) => p.evaluate(id => dockOpen(id), id);
const composer = (p, id) => p.locator(`.nwin[data-nwin="${id}"] .nw-ta`);
const send = (p, id) => p.locator(`.nwin[data-nwin="${id}"] [data-nw="send"]`).click();
const sendCalls = p => p.evaluate(() => __calls.filter(c => c.cmd === 'nova_send').map(c => ({thread:c.args.thread, agent:c.args.agent, text:c.args.text})));
const toast = p => p.locator('#toastMsg').textContent();
const report = p => p.click('nav a[data-view="laporan"]');
const install = p => p.locator('.nwin [data-nw="install"]').click();
const reportSignIn = p => p.locator('#btnLpSignIn:visible, .nwin [data-nw="login"]:visible').first();
const reply = (p, id, result) => p.evaluate(({id, ev}) => {
  __h['nova-event']({payload:{thread:id, ev}});
  __h['nova-done']({payload:{thread:id, code:0}});
}, {id, ev:{type:'result', ...result}});
let passed = 0;
let failed = 0;

async function scenario(name, opts, run) {
  const {p, b, errs} = await launch({vp:viewport, ...opts});
  p.setDefaultTimeout(3000);
  try {
    await run(p);
    assert.deepEqual(errs, [], 'page errors');
    ++passed;
    console.log(`PASS ${name}`);
  } catch (error) {
    ++failed;
    console.log(`FAIL ${name} | ${String(error.message).split('\n').slice(0, 3).join(' ')}`);
  } finally {
    await b.close();
  }
}

(async () => {
  await scenario('fresh dashboard greeting gives Nova an opening message', {reports:false, scan:{apps:[], inbox:[], mat_items:[], materials:0, raw_facts_kb:0}}, async p => {
    await p.locator('.hero-act [data-chat="nova"]').click();
    const calls = await sendCalls(p);
    const draft = await composer(p, 'nova').inputValue();
    assert.ok(draft.trim() || calls.some(c => c.thread === 'nova' && c.text.trim()), 'greeting opens an empty input and sends nothing');
  });
  await scenario('Nova and Raka each send one question and render one answer', {}, async p => {
    for (const id of ['nova', 'raka']) {
      await selectChat(p, id);
      await composer(p, id).fill(`QA question for ${id}`);
      await send(p, id);
      await p.waitForFunction(id => __calls.some(c => c.cmd === 'nova_send' && c.args.thread === id), id);
      await reply(p, id, {result:`QA answer from ${id}`});
      await p.locator(`.nwin[data-nwin="${id}"] .nw-log`).getByText(`QA answer from ${id}`).waitFor();
    }
    assert.deepEqual((await sendCalls(p)).map(c => c.thread), ['nova','raka']);
  });
  await scenario('normal connection goes from install to sign-in to chat', {extra:{nova_status:{installed:false,logged_in:false}}}, async p => {
    await selectChat(p, 'nova');
    await p.locator('.nwin [data-nw="install"]').waitFor();
    await p.evaluate(s => { __extra.nova_status = s; }, signedOut);
    await install(p);
    await p.locator('.nwin [data-nw="login"]').click();
    await p.evaluate(s => { __extra.nova_status = s; }, ready);
    await p.locator('.nwin [data-nw="recheck"]').click();
    await composer(p,'nova').waitFor();
    assert.deepEqual(await p.evaluate(() => __calls.filter(c => ['nova_install','nova_login'].includes(c.cmd)).map(c => c.cmd)), ['nova_install','nova_login']);
  });
  await scenario('installer denial explains Claude installation and offers a retry', {extra:{nova_status:{installed:false,logged_in:false},nova_install:{__throw:'Permission denied (os error 13)'}}}, async p => {
    await selectChat(p, 'nova');
    await install(p);
    const message = await p.locator('#dlgSheet').innerText();
    assert.doesNotMatch(message, /choose another folder/i);
    await p.locator('#dlgOk').click();
    await p.locator('.nwin [data-nw="install"]').waitFor();
  });
  await scenario('cancelled login is retryable and never sends', {extra:{nova_status:signedOut}}, async p => {
    await p.clock.install();
    await selectChat(p, 'nova');
    await p.locator('.nwin [data-nw="login"]').click();
    await p.clock.fastForward(6 * 60 * 1000);
    await p.waitForFunction(() => /not signed in|cancel/i.test(document.getElementById('toastMsg').textContent));
    assert.equal(await p.locator('.nwin [data-nw="login"]').isVisible(), true);
    assert.equal((await sendCalls(p)).length, 0);
  });
  await scenario('signed-out manual search does not show Searching or start a run', {extra:{nova_status:signedOut}}, async p => {
    await report(p);
    await p.click('#btnLpRun');
    await reportSignIn(p).waitFor();
    assert.equal((await sendCalls(p)).length, 0);
    const runStatus = await p.locator('#lpRun').textContent();
    assert.doesNotMatch(runStatus, /Searching/i);
  });
  await scenario('manual search starts exactly once after reconnect and records one report', {reports:false, extra:{nova_status:signedOut}}, async p => {
    await p.clock.install();
    await report(p);
    await p.click('#btnLpRun');
    const signIn = reportSignIn(p);
    await signIn.waitFor();
    const inline = await signIn.getAttribute('id') === 'btnLpSignIn';
    if (inline) await signIn.click();
    await p.evaluate(s => { __extra.nova_status = s; }, ready);
    if (inline) await p.clock.fastForward(10_000);
    else await p.locator('.nwin [data-nw="recheck"]').click();
    await composer(p,'lamaran').waitFor();
    if (!(await sendCalls(p)).length && await p.locator('#btnLpRun').isEnabled()) await p.click('#btnLpRun');
    await p.waitForFunction(() => __calls.some(c => c.cmd === 'nova_send'), { }, {timeout:3000}).catch(() => {});
    const calls = await sendCalls(p);
    assert.equal(calls.length, 1, `after reconnect saw ${calls.length} sends, retry button enabled: ${await p.locator('#btnLpRun').isEnabled()}`);
    assert.deepEqual(calls.map(c => [c.thread, c.agent]), [['lamaran', 'sinta']]);
    await p.evaluate(() => {
      state.data.reports = [{date:'2026-12-11', text:'QA sample report', data:null}];
      render();
    });
    assert.match(await toast(p), /report.*ready/i);
    assert.equal((await sendCalls(p)).length, 1);
  });
  for (const error of ['Claude Code is not installed yet.', 'Permission denied (os error 13)']) {
    await scenario(`chat preserves a draft after launch failure (${error})`, {extra:{nova_send:{__throw:error}}}, async p => {
      await selectChat(p,'nova');
      const draft = 'QA original question to preserve';
      await composer(p,'nova').fill(draft);
      await send(p,'nova');
      await p.waitForFunction(() => __calls.some(c => c.cmd === 'nova_send'));
      await p.waitForFunction(() => !novaSt('nova').run);
    assert.equal(await p.evaluate(() => novaSt('nova').draft), draft, 'composer draft was cleared after launch failed');
    });
  }
  await scenario('Change search opens settings or makes its draft behavior clear', {}, async p => {
    await report(p);
    await p.click('.rtabs [data-rtab="search"]');
    const button = p.getByRole('button', {name:'Change search', exact:true});
    const label = await button.innerText();
    const description = await button.getAttribute('aria-description') || await button.getAttribute('title') || '';
    await button.click();
    const settings = await p.locator('#btnSsRun').isVisible();
    assert.ok(settings || (await sendCalls(p)).length || /draft|edit|open.*chat/i.test(`${label} ${description}`), `button says "${label}" but only opens a draft`);
  });
  await scenario('dashboard Ask Raka makes its draft behavior clear', {scan:{apps:[],mat_items:[{name:'QA CV.pdf',kind:'file',kupas:'todo'}]}}, async p => {
    const button = p.locator('.att[data-chat="raka"]').filter({hasText:/Raka/i});
    const label = await button.innerText();
    const description = await button.getAttribute('aria-description') || await button.getAttribute('title') || '';
    await button.click();
    assert.ok((await sendCalls(p)).length || /draft|edit|open.*chat/i.test(`${label} ${description}`), 'Ask Raka only opens a draft without warning');
  });
  await scenario('interview preparation sends one request to Laras', {}, async p => {
    await p.click('nav a[data-view="interview"]');
    await p.locator('#view [data-chat="laras"][data-send]').first().click();
    await p.waitForFunction(() => __calls.some(c => c.cmd === 'nova_send'));
    assert.deepEqual((await sendCalls(p)).map(c => [c.thread,c.agent]), [['laras','laras']]);
    await reply(p,'laras',{result:'QA interview question'});
    await p.locator('.nwin[data-nwin="laras"] .nw-log').getByText('QA interview question').waitFor();
  });
  await scenario('schedule denial keeps toggle off and does not save auto-enable', {extra:{sched_status:offlineSchedule,sched_set:{__throw:'The system refused the daily task: Operation not permitted'}}}, async p => {
    await report(p);
    await p.locator('#lpSched [role="switch"]').click();
    await p.waitForFunction(() => /refused the daily task/i.test(document.getElementById('toastMsg').textContent + document.getElementById('lpSched').textContent));
    assert.equal(await p.locator('#lpSched [role="switch"]').getAttribute('aria-checked'), 'false');
    assert.equal(await p.evaluate(() => __calls.some(c => c.cmd === 'prefs_set' && c.args.key === 'sched' && c.args.value.on)), false);
  });
  await scenario('schedule enable is shown only when the simulated OS confirms registration', {extra:{sched_status:offlineSchedule,sched_set:{...offlineSchedule,registered:true}}}, async p => {
    await report(p);
    await p.locator('#lpSched [role="switch"]').click();
    await p.waitForFunction(() => __calls.some(c => c.cmd === 'sched_set'));
    await p.evaluate(() => { __extra.sched_status = {...__extra.sched_status,registered:true}; });
    await p.click('nav a[data-view="dash"]');
    await report(p);
    assert.equal(await p.locator('#lpSched [role="switch"]').getAttribute('aria-checked'), 'true');
  });
  await scenario('failed schedule repair is visible even before the first run', {extra:{sched_status:{...offlineSchedule,registered:true,last_end:0,last_ok:false,last_error:'The daily task could not be repaired.'}}}, async p => {
    await report(p);
    await p.locator('#lpSched [role="switch"]').waitFor();
    const line = await p.locator('#lpSched').innerText();
    assert.match(line, /could not be repaired|registration failed|inactive/i, 'status hides a failure to load the daily task');
  });
  await scenario('long filename wraps inside a narrow chat', {vp:{width:760,height:800}}, async p => {
    await selectChat(p,'nova');
    await p.evaluate(() => {
      novaSt('nova').msgs.push({role:'app',text:`QA file: ${'A'.repeat(220)}.pdf`,at:Date.now()});
      novaRefresh('nova');
    });
    const bubble = p.locator('.nwin[data-nwin="nova"] .wa-app > div').last();
    const overflow = await bubble.evaluate(e => e.scrollWidth - e.clientWidth);
    assert.ok(overflow <= 1, `app bubble overflows horizontally by ${overflow}px`);
  });
  await scenario('declining a synthetic permission card never retries the command', {}, async p => {
    await selectChat(p,'nova');
    await composer(p,'nova').fill('QA simulated refusal');
    await send(p,'nova');
    await p.waitForFunction(() => __calls.some(c => c.cmd === 'nova_send'));
    await reply(p,'nova',{result:'QA permission fixture',permission_denials:[{tool_name:'Bash',tool_input:{command:'echo QA_ONLY'}}]});
    const prompt = p.locator('.nwin[data-nwin="nova"] .wa-perm');
    await prompt.waitFor();
    assert.equal(await prompt.count(), 1);
    await prompt.locator('[data-perm="no"]').click();
    await prompt.waitFor({state:'hidden'});
    assert.equal((await sendCalls(p)).length, 1);
  });
  console.log(`Desktop journey: ${passed} passed, ${failed} failed`);
  process.exitCode = failed ? 1 : 0;
})().catch(error => { console.error(error); process.exitCode = 2; });
