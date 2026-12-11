// First journey, signed out: after the tutorial Nova does not open over the page, the floating chat stays off Applications while Claude is not signed in,
// the Dashboard offers "Sign in to Nova" as the way back, and Add application works without Claude. Signed in, Nova still opens by itself.
const {launch}=require('./harness.js'); let ok=0,bad=0; const t=(c,m)=>{ require('./report.js').rec(__filename,c,m); if(c) ok++; else { bad++; console.log('FAIL',m);} };
// A floating chat window (not just the bar of the chat list, which the Dashboard always shows) is open.
const dockShown=(p)=>p.evaluate(()=>{ const d=document.getElementById('dock'); return !!d&&!d.hidden&&!!d.querySelector('[data-nw="min"]'); });
async function open(logged_in){
  const r=await launch({vp:{width:1400,height:1000},extra:{nova_status:{installed:true,logged_in}, run_kit_script:'{"id":"acme-1"}'}}); return r;
}
(async()=>{
 // 1. signed out: Nova does not open after the tutorial, and the Applications page stays clear of the chat window
 let r=await open(false); let p=r.p;
 await p.evaluate(()=>{ nova.cli={installed:true,logged_in:false}; novaOpenIfReady(); }); await p.waitForTimeout(600);
 t(!(await dockShown(p)),'signed out: Nova does not open by itself after the tutorial');
 await p.click('nav a[data-view="apps"]'); await p.waitForTimeout(700);
 t(!(await dockShown(p)),'signed out: the chat window does not cover Applications');
 // 2. Add application works without Claude
 await p.click('#qaAdd'); await p.waitForTimeout(400);
 await p.fill('#qaC','Acme GmbH'); await p.fill('#qaR','Werkstudent Data'); await p.click('#dlgOk'); await p.waitForTimeout(900);
 const calls=await p.evaluate(()=>window.__calls.filter(c=>c.cmd==='run_kit_script').length);
 t(calls===1,'signed out: Add application saves the job without Claude ('+calls+' script call)');
 // 3. the Dashboard offers the way back to sign-in
 await p.click('nav a[data-view="dash"]'); await p.waitForTimeout(700);
 // The setup card is not shown for the complete dummy profile, so its first-step button is rendered from the real heroAct() into the page.
 const hb=await p.evaluate(()=>{ nova.cli={installed:true,logged_in:false}; const d=document.createElement('div'); d.id='wtiHero'; d.innerHTML=heroAct(0); document.getElementById('view').appendChild(d); const b=d.querySelector('button'); return {text:b.textContent.trim(),chat:b.dataset.chat,say:b.dataset.say||''}; });
 t(hb.text==='Sign in to Nova'&&hb.chat==='nova'&&hb.say==='','signed out: the first step button reads exactly "Sign in to Nova", opens Nova and carries no drafted message ('+JSON.stringify(hb)+')');
 await p.click('#wtiHero button'); await p.waitForTimeout(600);
 t(await dockShown(p),'signed out: "Sign in to Nova" on the Dashboard opens the Nova window');
 t(!(await p.evaluate(()=>window.__calls.some(c=>c.cmd==='nova_send'))),'signed out: "Sign in to Nova" sends no message by itself');
 await p.close(); await r.b.close();

 // 4. signed in: Nova still opens after the tutorial
 r=await open(true); p=r.p;
 await p.evaluate(()=>{ nova.cli={installed:true,logged_in:true}; novaOpenIfReady(); }); await p.waitForTimeout(700);
 t(await dockShown(p),'signed in: Nova opens after the tutorial as before');
 await p.close(); await r.b.close();
 r=await launch({reports:false,scan:{report_text:'',apps:[],inbox:[],mat_items:[],materials:0,raw_facts_kb:0},extra:{nova_status:{installed:true,logged_in:true}}}); p=r.p;
 await p.waitForFunction(()=>nova.cli?.logged_in, null, {timeout:3000});
 const firstStep=p.locator('.hero-act [data-chat="nova"]');
 t(/say hi/i.test(await firstStep.innerText()),'the visible first step changes to Say hi when the connection check finishes');
 await firstStep.click();
 t(/I just set up Vantage/i.test(await p.locator('.nwin[data-nwin="nova"] .nw-ta').inputValue()),'clicking the visible first step fills the Nova draft');
 t(await p.evaluate(()=>!window.__calls.some(c=>c.cmd==='nova_send')),'the greeting waits for the user to send it');
 await p.close(); await r.b.close();
 console.log(bad?('FAILED '+bad+' (passed '+ok+')'):('first_journey: all '+ok+' checks passed')); process.exit(bad?1:0);
})();
