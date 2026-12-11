// Data honesty: a damaged tracker file is said out loud (with what the app did), and the Applications tab never shows an empty or guessed
// tracker as if it were fine.
const {launch}=require('./harness.js'); let ok=0,bad=0; const t=(c,m)=>{ require('./report.js').rec(__filename,c,m); if(c) ok++; else { bad++; console.log('FAIL',m);} };
async function open(scan){ const r=await launch({vp:{width:1300,height:900},scan}); await r.p.click('nav a[data-view="apps"]'); await r.p.waitForTimeout(500); return r; }
(async()=>{
 for (const mode of ['board','list']) {
  for (const [prob, re] of [['',null],['restored',/last good copy/i],['damaged',/no good copy/i]]) {
   const r=await open({apps_problem:prob}); const p=r.p;
   if (mode==='list') { await p.click('[data-amode="list"]').catch(()=>{}); await p.waitForTimeout(300); }
   const txt=await p.evaluate(()=>document.getElementById('view').innerText);
   if (!prob) t(!(await p.$('#appsProblem')),mode+': a healthy tracker shows no warning');
   else {
    t(!!(await p.$('#appsProblem'))&&re.test(txt),mode+': '+prob+' tracker says so');
    if (prob==='damaged') {
     t(await p.evaluate(()=>{const b=document.querySelector('#appsProblem .btn'); return !!b&&b.dataset.agent==='arga'&&!!b.dataset.say&&b.dataset.send==='1';}),mode+': '+prob+' warning has a button that really asks Arga');
     const say=await p.evaluate(()=>document.querySelector('#appsProblem .btn').dataset.say);
     t(/applications\.last_good\.json/.test(say),mode+': the message names the backup file');
    } else {
     // a good copy exists: the app puts it back itself, no chat (before 0.11.1 this asked Arga)
     await p.evaluate(()=>{ window.__extra=Object.assign(window.__extra||{},{restore_tracker:'applications.damaged_2026-11-14.json'}); });
     await p.click('#btnTrackerRestore'); await p.waitForTimeout(500);
     const c=await p.evaluate(()=>({restore:window.__calls.filter(c=>c.cmd==='restore_tracker').length, sent:window.__calls.filter(c=>c.cmd==='nova_send').length, toast:document.getElementById('toastMsg').textContent}));
     t(c.restore===1&&c.sent===0&&/damaged_2026-11-14/.test(c.toast),mode+': restored tracker: the button restores the last good copy in the app and sends no message ('+JSON.stringify(c)+')');
    }
   }
   t(!/undefined|NaN|\[object/.test(txt),mode+': no undefined on the page');
   await r.b.close();
  }
 }
 // restore with no primary file: nothing was set aside, so the toast names no archive (and the archive-name case is covered above)
 {
  const rn=await open({apps_problem:'missing_copy'}); const pn=rn.p;
  await pn.evaluate(()=>{ window.__extra=Object.assign(window.__extra||{},{restore_tracker:'', heal:{'/x/pengguna':{apps_problem:'',apps:[]}}}); window.__calls.length=0; });
  await pn.click('#btnTrackerRestore'); await pn.waitForTimeout(600);
  const nr=await pn.evaluate(()=>({restore:window.__calls.filter(c=>c.cmd==='restore_tracker').length, banner:!!document.getElementById('appsProblem'), toast:document.getElementById('toastMsg').textContent}));
  t(nr.restore===1 && !nr.banner && /^Tracker restored from the last good copy\.$/.test(nr.toast), 'restore with no primary file: the toast names no archive ('+JSON.stringify(nr)+')');
  await rn.b.close();
 }
 // empty tracker text points at what really exists
 const r=await open({apps:[]}); await r.p.click('[data-amode="list"]').catch(()=>{}); await r.p.waitForTimeout(300);
 const e=await r.p.evaluate(()=>document.getElementById('view').innerText);
 t(!/Send a job posting to Nova/i.test(e),'the empty tracker does not send people to Nova'); await r.b.close();
 // an interview with no date is asked for on the Dashboard, and the button really asks Arga (a draft the user completes)
 const ND=[{id:'9',name:'Nodate GmbH',company:'Nodate GmbH',role:'Analyst',status:'Interview',fit:.8,date:new Date().toISOString().slice(0,10),next:'',due:'',folder:'',stage:'',missing:false,prep:false}];
 const rd=await launch({vp:{width:1300,height:900},scan:{apps:ND}}); await rd.p.waitForTimeout(600);
 const att=await rd.p.evaluate(()=>{ const h=document.createElement('div'); h.innerHTML=attention(state.data); return [...h.querySelectorAll('.att')].map(e=>({t:e.textContent.replace(/\s+/g,' '),chat:e.dataset.chat,agent:e.dataset.agent,say:e.dataset.say,draft:e.dataset.draft})); });
 const nd=att.find(a=>/Nodate GmbH/.test(a.t));
 t(!!nd&&/interview date missing/i.test(nd.t),'Dashboard asks for the missing interview date: '+JSON.stringify(att.map(a=>a.t)));
 t(!!nd&&!nd.chat&&!nd.say,'the interview date row sends nothing to a chat');
 // the row opens a small form; the app writes the date itself
 const q=rd.p; await q.evaluate(()=>goView('dash')); await q.waitForTimeout(400);
 await q.click('[data-ivdate]'); await q.waitForTimeout(300);
 t(await q.evaluate(()=>/Nodate GmbH/.test(document.getElementById('dlgSheet').innerText)&&!!document.getElementById('dlgIn')),'interview date: the row opens a form that names the company');
 await q.fill('#dlgIn','next friday'); await q.click('#dlgOk'); await q.waitForTimeout(400);
 t(await q.evaluate(()=>window.__calls.filter(c=>c.cmd==='set_next_step').length===0&&/2026-11-20/.test(document.getElementById('toastMsg').textContent)),'interview date: something that is not a date is refused with an example');
 await q.click('[data-ivdate]'); await q.waitForTimeout(300); await q.fill('#dlgIn','20.11.2026 14.30'); await q.click('#dlgOk'); await q.waitForTimeout(500);
 const sv=await q.evaluate(()=>({set:window.__calls.filter(c=>c.cmd==='set_next_step').map(c=>c.args), sent:window.__calls.filter(c=>c.cmd==='nova_send').length}));
 t(sv.set.length===1&&sv.set[0].id==='9'&&sv.set[0].due==='2026-11-20'&&sv.set[0].next==='Interview 14:30'&&sv.sent===0,'interview date: the app saves date and time as the next step and sends no message ('+JSON.stringify(sv)+')');
 await rd.b.close();
 // tracker problems from the scan (missing, missing_copy, unreadable): the banner says what is wrong, Restore only when a good copy exists,
 // moves are refused before any dialog or drag, and the cards stay visible
 const AP=[{id:'7',name:'Tracked GmbH',company:'Tracked GmbH',role:'Analyst',status:'Applied',fit:.7,date:'2026-11-01',next:'',due:'',folder:'',stage:'',missing:false,prep:false}];
 for (const [prob, re, restore] of [['missing',/is missing\. The cards shown come from your other sources/,false],['missing_copy',/The cards shown come from the last good copy/,true],['unreadable',/cannot read applications\.json/,false]]) {
   const r=await launch({vp:{width:1300,height:900},scan:{apps_problem:prob,apps:AP}}); const p=r.p;
   await p.click('nav a[data-view="apps"]'); await p.waitForTimeout(500);
   const b=await p.evaluate(()=>{ const el=document.getElementById('appsProblem'); return {banner:!!el, text:el?el.innerText:'', restore:!!document.getElementById('btnTrackerRestore'), retry:!!document.getElementById('btnTrackerRetry'), cards:document.querySelectorAll('.card[data-id]').length, blocked:window.trackerBlocksMove()}; });
   t(b.banner&&re.test(b.text), prob+': the banner says what is wrong ('+b.text.slice(0,70)+')');
   t(b.restore===restore, prob+': Restore the last good copy only when a good copy exists');
   t(b.retry===(prob==='unreadable'), prob+': Check again only when the file cannot be read');
   t(!/undefined|NaN|\[object/.test(b.text), prob+': no undefined in the banner');
   t(b.blocked&&b.cards===1, prob+': moves are paused and the card stays visible and readable');
   const drag=await p.evaluate(()=>{ const c=document.querySelector('.card[data-id]'); const r=c.getBoundingClientRect(); const x=r.left+10, y=r.top+10;
     c.dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,button:0,clientX:x,clientY:y})); document.dispatchEvent(new PointerEvent('pointermove',{clientX:x+60,clientY:y+5})); const g=!!document.querySelector('.ghost'); document.dispatchEvent(new PointerEvent('pointerup',{clientX:x+60,clientY:y+5})); return g; });
   t(!drag, prob+': a card cannot be dragged to another column');
   const mv=await p.evaluate(async()=>{ window.__calls.length=0; await moveApp('7','Applied','Interview'); return {mv:window.__calls.filter(c=>c.cmd==='move_application').length, dialog:!!document.getElementById('dlgOk'), toast:document.getElementById('toastMsg').textContent}; });
   t(mv.mv===0 && !mv.dialog && /paused/i.test(mv.toast), prob+': a move (Sent/Interview path too) is refused before any dialog ('+mv.toast.slice(0,40)+')');
   // bulk move from the board: select a card and press Move, nothing is moved and no dialog opens
   await p.click('#btSel').catch(()=>{}); await p.waitForTimeout(200);
   await p.click('.card[data-id="7"]').catch(()=>{}); await p.waitForTimeout(200);
   await p.evaluate(()=>{ window.__calls.length=0; });
   await p.click('#btMove').catch(()=>{}); await p.waitForTimeout(400);
   const bulk=await p.evaluate(()=>({mv:window.__calls.filter(c=>c.cmd==='move_application').length, dlg:!!document.getElementById('dlgOk'), toast:document.getElementById('toastMsg')?document.getElementById('toastMsg').textContent:''}));
   t(bulk.mv===0 && !bulk.dlg && /paused/i.test(bulk.toast), prob+': bulk move on a read-only tracker: no move call, no dialog ('+JSON.stringify(bulk)+')');
   await p.evaluate(()=>{ const b=document.getElementById('btSel'); if(b&&/Done|Fertig|Selesai/.test(b.textContent)) b.click(); });
   await p.waitForTimeout(200);
   if (restore) {
     // Restore: the app restores once, rescans, the healthy scan clears the banner, and Sent -> Interview is live again
     await p.evaluate((apps)=>{ window.__extra=Object.assign(window.__extra||{},{restore_tracker:'applications.damaged_2026-11-14.json', heal:{'/x/pengguna':{apps_problem:'',apps}}}); window.__calls.length=0; }, AP);
     await p.click('#btnTrackerRestore'); await p.waitForTimeout(600);
     const after=await p.evaluate(()=>({restore:window.__calls.filter(c=>c.cmd==='restore_tracker').length, scans:window.__calls.filter(c=>c.cmd==='scan').length, banner:!!document.getElementById('appsProblem'), toast:document.getElementById('toastMsg').textContent}));
     t(after.restore===1 && after.scans>=1 && !after.banner && /damaged_2026-11-14/.test(after.toast), prob+': Restore runs once, rescans, and the banner clears ('+JSON.stringify(after)+')');
     // Sent -> Interview through the card drawer: the real move call carries the right id
     await p.evaluate(()=>{ window.__calls.length=0; });
     await p.click('.card[data-id="7"]').catch(()=>{}); await p.waitForTimeout(400);
     await p.evaluate(()=>{ const s=document.getElementById('drMoveTo'); if(s){ s.value='Interview'; } });
     await p.click('#drMove').catch(()=>{}); await p.waitForTimeout(400);
     await p.evaluate(()=>{ const s=document.getElementById('dlgSel'); if(s) s.value='Interview R1'; });
     await p.click('#dlgOk').catch(()=>{}); await p.waitForTimeout(500);
     const mvc=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='move_application').map(c=>c.args));
     t(mvc.length===1 && String(mvc[0].id)==='7' && mvc[0].status==='Interview R1', prob+': after restore, Sent -> Interview calls move with the right id ('+JSON.stringify(mvc)+')');
   }
   if (prob==='unreadable') {
     await p.evaluate(()=>{ window.__calls.length=0; }); await p.click('#btnTrackerRetry'); await p.waitForTimeout(400);
     const rc=await p.evaluate(()=>({restore:window.__calls.filter(c=>c.cmd==='restore_tracker').length, scans:window.__calls.filter(c=>c.cmd!=='restore_tracker').length}));
     t(rc.restore===0 && rc.scans>0, prob+': Check again rescans and never restores ('+JSON.stringify(rc)+')');
   }
   await r.b.close();
 }
 console.log(`data: ${ok} ok, ${bad} bad`); process.exit(bad?1:0);
})();
