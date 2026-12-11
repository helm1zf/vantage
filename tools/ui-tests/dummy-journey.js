// One browser session on the real UI. The harness simulates Tauri and Claude.
const assert = require('node:assert/strict');
const {launch} = require('./harness');

const root = '/dummy/isolated/Vantage/Dummy Applicant';
const missing = {installed:false, logged_in:false, state:'missing'};
const signedOut = {installed:true, logged_in:false, state:'not_logged_in'};
const ready = {installed:true, logged_in:true, state:'ready'};
const off = {supported:true, registered:false, time:'07:00'};

async function journey(){
  const {p, b, errs} = await launch({
    reports:false,
    scan:{report_text:'', apps:[], inbox:[], mat_items:[], materials:0, raw_facts_kb:0, full_name:'Dummy Applicant'},
    extra:{nova_status:missing, default_vantage_dir:'/dummy/isolated/Vantage', vantage_setup:root, sched_status:off},
  });
  p.setDefaultTimeout(7500);
  const view = name => p.locator('nav a[data-view="' + name + '"]').click();
  const chat = id => p.locator('.nwin[data-nwin="' + id + '"]');
  const sent = id => p.waitForFunction(
    id => __calls.some(c => c.cmd === 'nova_send' && c.args.thread === id), id,
  );
  const finish = (id, result, denials = []) => p.evaluate(({id, result, denials}) => {
    __h['nova-event']({payload:{thread:id, ev:{type:'result', result, permission_denials:denials}}});
    __h['nova-done']({payload:{thread:id, code:0}});
  }, {id, result, denials});
  try {
    // The test harness normally starts with a profile. Clear the mock session before clicking Get started.
    await p.evaluate(() => { folder = ''; store.set(''); state.data = null; render(); });
    await p.click('#btnPick');
    await p.click('#dlgOk');
    await p.fill('#dlgIn', 'Dummy Applicant');
    await p.click('#dlgOk');
    await p.waitForFunction(path => localStorage.getItem('vantage.folder') === path, root);
    console.log('PASS Created the dummy profile through Get started.');

    await p.click('#btnTour');
    await p.click('#tour [data-sec="basics"]');
    const next = p.locator('#tour [data-tact=next]');
    await next.waitFor();
    let turns = 0;
    while (await next.isVisible() && turns < 12){
      await next.click();
      turns++;
    }
    await p.click('#tour [data-tact=close]');
    assert(turns > 0);
    console.log('PASS Completed ' + turns + ' introductory tour screens.');

    await view('dash');
    const first = p.locator('.hero-act [data-chat="nova"]');
    await first.click();
    await chat('nova').locator('[data-nw=install]').waitFor();
    await p.evaluate(s => { __extra.nova_status = s; }, signedOut);
    await chat('nova').locator('[data-nw=install]').click();
    await chat('nova').locator('[data-nw=login]').click();
    await p.evaluate(s => {
      __extra.nova_status = s;
      const {attemptId} = __calls.filter(c => c.cmd === 'nova_login').at(-1).args;
      __h['nova-login-done']({payload:{code:0, attemptId}});
    }, ready);
    await chat('nova').locator('.nw-ta').waitFor();
    console.log('PASS Installed and connected the simulated Claude account.');

    await first.click();
    await chat('nova').locator('[data-nw=send]').click();
    await sent('nova');
    await finish('nova', 'Nova dummy: profil bisa dilanjutkan lewat teks.', [
      {tool_name:'Bash', tool_input:{command:'echo QA_ONLY'}},
    ]);
    const consent = chat('nova').locator('.wa-perm');
    await consent.waitFor();
    assert.equal(await consent.count(), 1);
    await consent.locator('[data-perm=no]').click();
    await consent.waitFor({state:'hidden'});
    console.log('PASS Sent the onboarding question and declined the one simulated permission request.');

    await view('profil');
    await p.locator('#dock .nlist [data-nw=toggle]').first().click();
    await p.locator('#dock [data-novachat=raka]').click();
    const raka = chat('raka');
    await raka.locator('.nw-ta').fill('Saya mencari Werkstudent Data. Pengalaman dummy saya adalah SQL.');
    await raka.locator('[data-nw=send]').click();
    await sent('raka');
    await finish('raka', 'Raka dummy: target Werkstudent Data dicatat.');
    await raka.getByText('Raka dummy: target Werkstudent Data dicatat.').waitFor();
    await p.locator('#dock .nlist [data-nw=toggle]').first().click();
    await raka.getByRole('button', {name:'Close', exact:true}).click();
    console.log('PASS Continued the profile interview through Raka.');

    await view('laporan');
    await p.getByText('No morning report yet.', {exact:false}).waitFor();
    await p.click('#btnLpRun');
    await sent('lamaran');
    await p.evaluate(() => __h['nova-event']({
      payload:{thread:'lamaran', ev:{type:'system', subtype:'init', session_id:'sinta-dummy'}},
    }));
    await p.locator('#lpRun').getByText(/Searching/).waitFor();
    await finish('lamaran', 'Sinta: dummy report written.');
    await p.evaluate(() => {
      const now = new Date();
      const date = now.getFullYear() + '-' + String(now.getMonth() + 1).padStart(2, '0') + '-' + String(now.getDate()).padStart(2, '0');
      state.data.reports = [{date, text:'Dummy Morning Report', data:{run:1, fokus:'Dummy Morning Report', rekomendasi:[]}}];
      render();
    });
    await p.getByText('New Morning Report is ready').waitFor();
    await chat('lamaran').getByRole('button', {name:'Close', exact:true}).click();
    console.log('PASS Started from an empty report view and observed the first dummy result from Sinta.');

    await view('interview');
    const laras = p.locator('#view .nwin[data-nwin="laras"]');
    await laras.locator('.nw-ta').fill('Ayo latihan satu pertanyaan interview Werkstudent Data.');
    await laras.locator('[data-nw=send]').click();
    await sent('laras');
    await finish('laras', 'Laras dummy: jelaskan satu proyek SQL kamu.');
    await p.getByText('Laras dummy: jelaskan satu proyek SQL kamu.').first().waitFor();
    console.log('PASS Started a practice interview with Laras.');

    await view('laporan');
    const toggle = p.locator('#lpSched [role=switch]');
    await p.evaluate(s => { __extra.sched_set = {...s, reason:'Dummy OS refused', can_retry:true}; }, off);
    await toggle.click();
    await p.locator('#lpSched').getByText('Dummy OS refused', {exact:false}).waitFor();
    assert.equal(await toggle.getAttribute('aria-checked'), 'false');
    await p.evaluate(s => {
      __extra.sched_set = {...s, registered:true};
      __extra.sched_status = __extra.sched_set;
    }, off);
    await p.locator('#lpSched').getByRole('button', {name:'Try again'}).click();
    await p.waitForFunction(() => document.querySelector('#lpSched [role=switch]').getAttribute('aria-checked') === 'true');
    const calls = await p.evaluate(() => __calls.filter(c => ['nova_send','sched_set'].includes(c.cmd))
      .map(({args}) => [args.root, args.thread || args.on, args.agent || null]));
    assert(calls.every(call => call[0] === root));
    assert.deepEqual(calls.map(call => call[1]), ['nova','raka','lamaran','laras',true,true]);
    assert.deepEqual(errs, []);
    console.log('PASS Retried the daily schedule and used the selected profile in all four chats and both schedule requests.');
  } finally { await b.close(); }
}

journey().catch(e => { console.error(e); process.exitCode = 1; });
