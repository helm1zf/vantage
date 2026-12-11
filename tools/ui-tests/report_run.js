// Morning Report run, first-journey fixes: "Starting" until Sinta has really started, "Searching" only then, signed out -> sign in -> one start,
// failure frees the Find button with a reason and Try again, Stop waiting, Change search opens the existing settings, Sapa Nova writes the first step into the box,
// a finished Inbox tidy-up shows its one change clipped and long names do not spill, and a denied macOS folder explains itself.
// Mock backend events are fed through the listeners the harness registers (window.__h): nova-event and nova-done.
const {launch}=require('./harness.js'); let ok=0,bad=0; const t=(c,m)=>{ require('./report.js').rec(__filename,c,m); if(c) ok++; else { bad++; console.log('FAIL',m);} };
const sent=(p)=>p.evaluate(()=>window.__calls.filter(c=>c.cmd==='nova_send').length);
const lpText=(p)=>p.evaluate(()=>{ const e=document.getElementById('lpRun'); return e&&!e.hidden?e.innerText.replace(/\s+/g,' ').trim():''; });
const runBtnOn=(p)=>p.evaluate(()=>!document.getElementById('btnLpRun').disabled);
const feed=(p,ev)=>p.evaluate((e)=>window.__h['nova-event']({payload:{thread:'lamaran',ev:e}}), ev);
const done=(p,err)=>p.evaluate((e)=>window.__h['nova-done']({payload:{thread:'lamaran',code:1,stderr:e}}), err);
async function open(extra){
  const r=await launch({vp:{width:1400,height:1000},extra}); const p=r.p;
  await p.click('nav a[data-view="laporan"]'); await p.waitForTimeout(900); return r;
}
(async()=>{
 // 1-4. signed in: Find jobs now says Starting, not Searching, until Claude opened Sinta's session; then Searching; the run ends clean
 let r=await open({nova_status:{installed:true,logged_in:true}}); let p=r.p;
 await p.click('#btnLpRun'); await p.waitForTimeout(700);
 let lt=await lpText(p);
 t(/^Starting… since/.test(lt)&&!/Searching/.test(lt),'before Sinta starts the label says Starting, not Searching: "'+lt+'"');
 t(await sent(p)===1,'one request is sent to Sinta');
 t(!(await runBtnOn(p)),'Find jobs now is busy while the report starts');
 await feed(p,{type:'system',subtype:'init',session_id:'s-sinta-1'}); await p.waitForTimeout(200);
 lt=await lpText(p);
 t(/^Searching… since/.test(lt),'once Sinta has started the label says Searching: "'+lt+'"');
 await p.evaluate(()=>window.__h['nova-event']({payload:{thread:'lamaran',ev:{type:'result',result:'Sinta: 3 Treffer gespeichert.'}}}));
 await done(p,''); await p.waitForTimeout(300);
 lt=await lpText(p);
 t(/Sinta has finished/.test(lt)&&!(await runBtnOn(p)),'a run that answered without a new report says so and stays busy: "'+lt+'"');
 await p.click('#btnLpCancel'); await p.waitForTimeout(300);
 t(await runBtnOn(p)&&!(await lpText(p)),'Stop waiting after an answer frees Find jobs now'); await p.close(); await r.b.close();

 // 5. failure: the reason is shown, the button is free, Try again sends one new request
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 await p.click('#btnLpRun'); await p.waitForTimeout(700);
 await feed(p,{type:'system',subtype:'init',session_id:'s-sinta-2'}); await done(p,'Sinta crashed: disk unavailable'); await p.waitForTimeout(300);
 lt=await lpText(p);
 t(/Search failed: Sinta crashed/.test(lt),'a failed run says why: "'+lt+'"');
 t(await runBtnOn(p),'a failed run frees Find jobs now');
 t(await p.evaluate(()=>!!document.getElementById('btnLpRetry')),'a failed run offers Try again');
 await p.click('#btnLpRetry'); await p.waitForTimeout(700);
 t(await sent(p)===2,'Try again sends exactly one new request ('+(await sent(p))+' in total)');
 t(!/Search failed/.test(await lpText(p)),'the old failure is gone when the new run starts');
 await p.close(); await r.b.close();

 // 6. Stop waiting: the page lets go at once, the run is not reported as failed
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 await p.click('#btnLpRun'); await p.waitForTimeout(700);
 await p.click('#btnLpCancel'); await p.waitForTimeout(300);
 t(!(await lpText(p)),'Stop waiting hides the run line');
 t(await runBtnOn(p)&&await p.evaluate(()=>!document.getElementById('btnLpRetry')),'Stop waiting frees Find jobs now with no error message');
 await p.close(); await r.b.close();

 // 7-9. signed out: the report waits (no request is sent), signing in starts it exactly once
 r=await open({nova_status:{installed:true,logged_in:false}}); p=r.p;
 await p.click('#btnLpRun'); await p.waitForTimeout(700);
 lt=await lpText(p);
 t(/Waiting for sign-in/.test(lt)&&!/Searching|Starting/.test(lt),'signed out: the label waits for sign-in: "'+lt+'"');
 t(await sent(p)===0,'signed out: nothing is sent before the sign-in');
 await p.evaluate(()=>{ window.__extra.nova_status={installed:true,logged_in:true}; });
 const lbl=await p.evaluate(()=>{const b=document.getElementById('btnLpSignIn');return b&&b.offsetParent!==null?b.textContent.trim():'';});
 t(lbl==='Sign in to Nova','Claude installed: the waiting line shows exactly "Sign in to Nova" ("'+lbl+'")');
 await p.click('#btnLpSignIn'); await p.waitForTimeout(400);
 t(await p.evaluate(()=>window.__calls.some(c=>c.cmd==='nova_login')),'Sign in to Nova starts the sign-in directly (nova_login is called)'); await p.waitForTimeout(8600);
 t(await sent(p)===1,'signed in: the waiting report starts once ('+(await sent(p))+' sent)');
 await p.waitForTimeout(3500);
 t(await sent(p)===1,'a later sign-in signal does not send the report again');
 t(/^Starting… since/.test(await lpText(p)),'after sign-in the label is Starting until Sinta starts');
 await p.close(); await r.b.close();

 // 9b. Claude not installed: the waiting line says exactly "Connect Claude" and opens Nova setup, it does not start a sign-in
 r=await open({nova_status:{installed:false,logged_in:false}}); p=r.p;
 await p.click('#btnLpRun'); await p.waitForTimeout(700);
 const lblSetup=await p.evaluate(()=>{const b=document.getElementById('btnLpSignIn');return b&&b.offsetParent!==null?b.textContent.trim():'';});
 t(lblSetup==='Connect Claude','Claude not installed: the waiting line shows exactly "Connect Claude" ("'+lblSetup+'")');
 await p.click('#btnLpSignIn'); await p.waitForTimeout(900);
 t(!(await p.evaluate(()=>window.__calls.some(c=>c.cmd==='nova_login'))),'Connect Claude sends no sign-in request');
 t(await p.evaluate(()=>state.view==='dash'&&!!document.getElementById('dock')&&!document.getElementById('dock').hidden),'Connect Claude goes to the Dashboard with the Nova window open (setup)');
 t(await sent(p)===0,'Connect Claude sends nothing to a chat');
 await p.close(); await r.b.close();

 // 10-11. Change search opens the existing settings dialog; Sapa Nova writes the first step into the box and sends nothing
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 await p.click('.rtabs [data-rtab="search"]'); await p.waitForTimeout(300);
 await p.click('#btnRsChange'); await p.waitForTimeout(500);
 t(await p.evaluate(()=>!document.getElementById('drawer').hidden&&!!document.querySelector('#drawer input[name="kata_kunci"], #drawer input')),'Change search opens the existing search settings drawer');
 t(await sent(p)===0,'Change search sends nothing to a chat');
 await p.close(); await r.b.close();
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 const hero=await p.evaluate(()=>heroAct(0));
 t(/data-say="Hi Nova, I just set up Vantage/.test(hero),'Say hi to Nova has its first step written out');
 t(/data-say=""/.test(await p.evaluate(()=>heroAct(2)))&&await sent(p)===0,'the other first-journey buttons still only open their chat');
 await p.close(); await r.b.close();

 // 12. a finished tidy-up with one long file name: the summary clips it and the list stays inside the card
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 await p.click('nav a[data-view="inbox"]'); await p.waitForTimeout(700);
 const long='Bewerbung_Werkstudent_Datenanalyse_SAP_Hamburg_2026_final_v3_mit_Anschreiben_und_Lebenslauf.pdf';
 await p.evaluate((n)=>{ LASTT={moved:[[n,'01_user_documents/materials/'+n]],skipped:[],duplicates:[],trashed:[]}; drawLastTidy(); }, long);
 const sum=await p.evaluate(()=>document.querySelector('.lasttidy summary').innerText);
 t(sum.length<90&&/…/.test(sum),'one change: the summary shows its name clipped ('+sum.length+' chars)');
 const fits=await p.evaluate(()=>{ const c=document.querySelector('.lasttidy'), s=document.querySelector('.lasttidy .lt-body'); return !c||!s||s.scrollWidth<=s.clientWidth+1 && c.scrollWidth<=c.clientWidth+1; });
 t(fits,'the card does not spill over with a long name');
 await p.close(); await r.b.close();

 // 13. a macOS denial is explained as "macOS blocked", not as a write-permission problem
 r=await open({nova_status:{installed:true,logged_in:true}}); p=r.p;
 const fe=await p.evaluate(()=>[friendlyError({message:'Operation not permitted (os error 1)'}),friendlyError({message:'Permission denied (os error 13)'})]);
 t(/macOS blocked Vantage/.test(fe[0])&&/not allowed to write/.test(fe[1]),'a macOS denial and a write-permission error get different explanations');
 await p.close(); await r.b.close();

 // 14. the OS refuses the daily task: the switch stays off, the reason and Try again show, nothing is saved as on; Try again that works clears the error
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:{supported:true,registered:false,time:'07:00'},sched_set:{supported:true,registered:false,reason:'Windows denied the task',can_retry:true,time:'07:00'}}); p=r.p;
 await p.click('#lpSched .sw'); await p.waitForTimeout(500);
 let sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/Could not turn the daily search on/.test(sl)&&/Windows denied the task/.test(sl),'a refused task says why: "'+sl.slice(0,120)+'"');
 t(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="sched-on"]')),'a refused task offers Try again');
 t(await p.evaluate(()=>{ const s=document.querySelector('#lpSched .sw'); return s&&s.getAttribute('aria-checked')==='false'; }),'the switch stays off');
 const saved=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='prefs_set'&&c.args.key==='sched').pop());
 t(!saved||saved.args.value.on===false,'nothing is saved as on ('+JSON.stringify(saved&&saved.args)+')');
 await p.evaluate(()=>{ window.__extra.sched_set={supported:true,registered:true,time:'07:00'}; window.__extra.sched_status={supported:true,registered:true,time:'07:00'}; });
 await p.click('#lpSched [data-act="sched-on"]'); await p.waitForTimeout(500);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(!/Could not turn the daily search on/.test(sl)&&await p.evaluate(()=>document.querySelector('#lpSched .sw').getAttribute('aria-checked')==='true'),'Try again that works turns it on and clears the error');
 await p.close(); await r.b.close();

 // 15. two different replies: sched_set refuses with a reason, retry and time; the next sched_status repeats none of them. Try again and the time must still show.
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:{supported:true,registered:false,time:'',reason:'',can_retry:false},sched_set:{registered:false,time:'08:25',reason:'Fixture: permission declined',can_retry:true}}); p=r.p;
 await p.click('#lpSched .sw'); await p.waitForTimeout(500);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/Fixture: permission declined/.test(sl),'the reason of the refusal stays visible after the status refresh');
 t(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="sched-on"]')),'Try again stays visible even though sched_status says can_retry:false');
 t(await p.evaluate(()=>document.getElementById('schT').value==='08:25'),'the time of the refused task stays (08:25)');
 await p.close(); await r.b.close();

 // 16. the last scheduled run failed: Try again starts the scheduler's run again (sched_run_now). It does not re-register the task, sends nothing to Nova and opens no chat.
 // The finished result is not injected before the click: it is written by the run, and the page shows it when it reads sched_status again.
 const failing={supported:true,registered:true,time:'07:00',last_end:1999000000,last_ok:false,last_error:'Sinta crashed: disk unavailable'};
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{started:true}}); p=r.p;
 let before=await sent(p);
 t(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="retry"]')),'a failed scheduled run offers Try again in the schedule card');
 await p.click('#lpSched [data-act="retry"]'); await p.waitForTimeout(500);
 const runCalls=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_run_now').length);
 const setCalls=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_set').length);
 t(runCalls===1&&setCalls===0,'Try again calls sched_run_now once and does not re-register the task (run '+runCalls+', set '+setCalls+')');
 t(await sent(p)===before,'Try again sends nothing to Nova and opens no chat');
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/has started/.test(sl)&&/Sinta crashed/.test(sl),'a started retry says so and keeps the old failure until the run writes its result: "'+sl.slice(0,120)+'"');
 await p.evaluate(()=>{ window.__extra.sched_status={supported:true,registered:true,time:'07:00',last_end:1999000100,last_ok:true}; });
 await p.click('nav a[data-view="dash"]'); await p.waitForTimeout(300);
 await p.click('nav a[data-view="laporan"]'); await p.waitForTimeout(700);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(!/Last run failed/.test(sl)&&!/has started/.test(sl),'reopening the page reads sched_status and shows the finished run, without the failure: "'+sl.slice(0,100)+'"');
 await p.close(); await r.b.close();

 // 17. a retry that cannot start (the app refuses, or an older app has no sched_run_now): the old failure stays, the reason shows, Try again stays, nothing opens
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{started:false,reason:'Fixture: the run could not start',can_retry:true}}); p=r.p;
 before=await sent(p);
 await p.click('#lpSched [data-act="retry"]'); await p.waitForTimeout(500);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/Sinta crashed/.test(sl)&&/Fixture: the run could not start/.test(sl),'a retry that cannot start keeps the old failure and shows the reason: "'+sl.slice(0,120)+'"');
 t(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="retry"]')),'a retry that can be tried again still offers Try again');
 t(await sent(p)===before,'a retry that cannot start sends nothing to Nova and opens no chat');
 await p.close(); await r.b.close();

 // 18. the command call itself fails: the old failure stays, the card says the retry could not start
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{__throw:'unknown command sched_run_now'}}); p=r.p;
 await p.click('#lpSched [data-act="retry"]'); await p.waitForTimeout(500);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/Sinta crashed/.test(sl)&&/could not start/.test(sl),'when the retry call fails the old failure stays and says it could not start: "'+sl.slice(0,120)+'"');
 await p.close(); await r.b.close();

 // 19. while the scheduler's run is going on (sched_status running:true) the failed-run card offers no Try again and says a run is going on
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:{...failing,running:true}}); p=r.p;
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/A run is going on now/.test(sl)&&!(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="retry"]'))),'a running scheduler offers no Try again and says a run is going on');
 await p.close(); await r.b.close();

 // 20. retry -> running -> new result on the report page that stays open (no reopen): a double click starts one request, the page reads sched_status while
 // the run goes on and shows the new result by itself, leaving the page stops the reading, and nothing opens a chat or sends to Nova
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{started:true}}); p=r.p;
 before=await sent(p);
 await p.evaluate(()=>{ const b=document.querySelector('#lpSched [data-act="retry"]'); if(b){ b.click(); b.click(); } });
 await p.waitForTimeout(400);
 const dblCalls=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_run_now').length);
 t(dblCalls===1,'a double click starts one retry request (sched_run_now called '+dblCalls+' time(s))');
 t(!(await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="retry"]'))),'while the retry is going on, Try again is not offered');
 await p.evaluate(()=>{ window.__extra.sched_status={supported:true,registered:true,time:'07:00',last_end:1999000000,last_ok:false,last_error:'Sinta crashed: disk unavailable',running:true}; });
 await p.waitForTimeout(5800);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/A run is going on now/.test(sl),'the open card shows the run as going on, without a reopen: "'+sl.slice(0,120)+'"');
 await p.click('nav a[data-view="dash"]'); await p.waitForTimeout(300);
 const c1=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 await p.waitForTimeout(5800);
 const c2=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 t(c1===c2,'leaving the report page stops reading sched_status ('+c1+' then '+c2+')');
 await p.evaluate(()=>{ window.__extra.sched_status={supported:true,registered:true,time:'07:00',last_end:1999000100,last_ok:true,running:false}; });
 await p.click('nav a[data-view="laporan"]'); await p.waitForTimeout(5800);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(!/Last run failed/.test(sl)&&!/going on|has started/.test(sl),'the new result shows on its own when the page is back, with no failure or progress left: "'+sl.slice(0,100)+'"');
 t(await sent(p)===before,'the retry sent nothing to Nova and opened no chat');
 await p.close(); await r.b.close();

 // 21. a run longer than the old 5-minute cap: with a simulated clock, 12 minutes after Try again the open card still follows the run
 // (the backend reports running), then the new result shows on the same page, without a reopen. The Rust side may wait 10 minutes between attempts.
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{started:true}}); p=r.p;
 await p.clock.install();
 await p.click('#lpSched [data-act="retry"]'); await p.clock.runFor(1000);
 await p.evaluate((f)=>{ window.__extra.sched_status=Object.assign({},f,{running:true}); }, failing);
 let reads0=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 await p.clock.runFor(12*60*1000);
 let reads1=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(reads1-reads0>=100&&/A run is going on now/.test(sl),'after 12 minutes the open card still follows the run ('+(reads1-reads0)+' reads): "'+sl.slice(0,100)+'"');
 await p.evaluate(()=>{ window.__extra.sched_status={supported:true,registered:true,time:'07:00',last_end:1999000100,last_ok:true,running:false}; });
 await p.clock.runFor(6000);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(!/Last run failed|going on|has started/.test(sl),'the new result shows on the same open page, with no failure or progress left: "'+sl.slice(0,100)+'"');
 await p.close(); await r.b.close();

 // 22. the backend never confirms the retry: with a simulated clock the card says so after the confirm window, claims no success, and Check again reads the status
 r=await open({nova_status:{installed:true,logged_in:true},sched_status:failing,sched_run_now:{started:true}}); p=r.p;
 await p.clock.install();
 await p.click('#lpSched [data-act="retry"]'); await p.clock.runFor(4*60*1000);
 sl=await p.evaluate(()=>document.getElementById('lpSched').innerText.replace(/\s+/g,' '));
 t(/has not confirmed the retry/.test(sl)&&!/Vantage has started|going on|succeeded|worked/i.test(sl)&&await p.evaluate(()=>!!document.querySelector('#lpSched [data-act="sched-retry"]')),'a retry the backend never confirms says so, claims no success and offers Check again: "'+sl.slice(0,120)+'"');
 t(/Sinta crashed/.test(sl),'the old failure stays visible while the retry is unconfirmed');
 const reads2=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 await p.clock.runFor(60*1000);
 const reads3=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 t(reads2===reads3,'reading stops once the retry is unconfirmed ('+reads2+' then '+reads3+')');
 await p.click('#lpSched [data-act="sched-retry"]'); await p.clock.runFor(1000);
 const reads4=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='sched_status').length);
 t(reads4>reads3,'Check again reads the status now');
 await p.close(); await r.b.close();

 console.log(bad?('FAILED '+bad+' (passed '+ok+')'):('report_run: all '+ok+' checks passed')); process.exit(bad?1:0);
})();
