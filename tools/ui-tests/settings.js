// Settings: theme, language and reminders live on ONE page (dropdowns), not as corner buttons; updating is only the top-right button.
const {launch}=require('./harness.js'); let ok=0,bad=0; const t=(c,m)=>{ require('./report.js').rec(__filename,c,m); if(c) ok++; else { bad++; console.log('FAIL',m);} };
(async()=>{
 const r=await launch({vp:{width:1300,height:900}}), p=r.p;
 t(await p.evaluate(()=>!document.getElementById('btnTheme')&&!document.getElementById('btnLang')&&!document.getElementById('langMenu')),'no theme or language buttons in the corner');
 t(await p.evaluate(()=>!document.getElementById('updPill')&&!document.getElementById('appUpd')&&!!document.getElementById('btnUpdate')),'one update control: the top-right button');
 await p.click('nav a[data-view="settings"]'); await p.waitForTimeout(400);
 t(await p.evaluate(()=>document.getElementById('title').textContent.trim()==='Settings'),'the page is titled Settings');
 t(await p.evaluate(()=>['stTheme','stLang','stBackup','stTour'].every(i=>document.getElementById(i)&&document.getElementById(i).tagName==='SELECT')),'choices are dropdowns');
 t(await p.evaluate(()=>document.querySelectorAll('#view .btn.primary').length===0),'Settings has no accent button');
 await p.selectOption('#stTheme','dark'); t(await p.evaluate(()=>document.documentElement.dataset.theme==='dark'&&prefs.theme==='dark'),'theme applies and is saved');
 await p.selectOption('#stTheme','light'); t(await p.evaluate(()=>document.documentElement.dataset.theme==='light'),'light again');
 await p.selectOption('#stBackup','off'); t(await p.evaluate(()=>prefs.backupOff===true),'backup reminder can be switched off');
 await p.selectOption('#stBackup','on'); t(await p.evaluate(()=>prefs.backupOff===false),'and back on (it was a one-way link before)');
 await p.selectOption('#stTour','off'); t(await p.evaluate(()=>prefs.tourOff===true),'tutorial off'); await p.selectOption('#stTour','on');
 t(await p.evaluate(()=>!document.getElementById('stCards')),'no "Dashboard cards" row (there is nothing to hide any more)');
 await p.click('#stMorning'); await p.waitForTimeout(300); t(await p.evaluate(()=>state.view==='laporan'),'the Morning report button opens it');
 await p.click('nav a[data-view="settings"]'); await p.selectOption('#stLang','de'); await p.waitForTimeout(400);
 t(await p.evaluate(()=>lang==='de'&&prefs.lang==='de'&&/Darstellung/.test(document.getElementById('view').innerText)),'language changes the page at once and is saved');
 t(!r.errs.length,'no page errors: '+r.errs.join('|'));
 await r.b.close();
 const sessions={nova:{id:'claude-session'},'codex:nova':{id:'00000000-0000-0000-0000-000000000001'}};
 const codex=await launch({prefs:{nova_sessions:sessions},extra:{nova_status_by_provider:{claude:{installed:false,logged_in:false},codex:{installed:false,logged_in:false}}}});
 const cp=codex.p;
 await cp.click('nav a[data-view="settings"]');
 await cp.click('#stProviderOpen');
 await cp.click('#dock [data-provider="codex"]');
 await cp.click('#dock [data-nw="codex-docs"]');
 t(await cp.evaluate(()=>__prefs.ai_provider==='codex'&&__calls.some(c=>c.cmd==='open_url'&&c.args.url==='https://developers.openai.com/codex/cli/')),'the AI provider choice saves Codex and opens its official installation page');
 await cp.evaluate(()=>{ __extra.nova_status_by_provider.codex={installed:true,logged_in:false}; });
 await cp.click('#dock [data-nw="recheck"]');
 await cp.click('#dock [data-nw="login"]');
 t(await cp.evaluate(()=>__calls.some(c=>c.cmd==='nova_login'&&c.args.root==='/x/pengguna')),'Codex sign-in uses the current Vantage folder');
 await cp.locator('#dock [data-nw="login"]:disabled').waitFor();
 t(await cp.locator('#dock [data-nw="login"]').isDisabled(),'the sign-in button waits for the running Codex login');
 await cp.evaluate(()=>{
   const root='/x/pengguna', provider='codex';
   __h['nova-login']({payload:{root,provider,line:'Help: https://example.com/help'}});
 });
 t(await cp.evaluate(()=>nova.login===null),'unrelated CLI output cannot populate the sign-in link');
 await cp.evaluate(()=>__h['nova-login']({payload:{root:'/x/pengguna',provider:'codex',line:'https://auth.openai.com/oauth/authorize?state=test'}}));
 await cp.locator('#dock [data-nw="login-link"]').waitFor();
 await cp.evaluate(()=>__h['nova-login-done']({payload:{root:'/x/pengguna',success:false}}));
 await cp.locator('#dock [data-nw="login"]:enabled').waitFor();
 await cp.click('#dock [data-nw="login"]');
 await cp.evaluate(()=>{
   __extra.nova_status_by_provider.codex.logged_in=true;
   __h['nova-login-done']({payload:{root:'/x/pengguna',success:true}});
 });
 await cp.locator('#dock .nw-ta[data-id="nova"]').waitFor();
 t(await cp.locator('#dock .nw-log').innerText().then(s=>s.includes('Hai! Ada yang mau dibahas?')),'Codex opens the existing chat history');
 await cp.evaluate(async()=>{
   const s=__prefs.nova_sessions['codex:nova']; Object.assign(s,{day:novaDay(),last:Date.now(),turns:1});
   await novaSend('Update my progress');
 });
 t(await cp.evaluate(()=>{
   const send=__calls.find(c=>c.cmd==='nova_send');
   return send?.args.aiProvider==='codex'&&send.args.session===__prefs.nova_sessions['codex:nova'].id&&!__calls.some(c=>c.cmd==='nova_quick');
 }),'Codex resumes its own session without starting the Claude quick reply');
 await cp.evaluate(()=>{
   const e=(ev)=>__h['nova-event']({payload:{thread:'nova',ev}});
   e({type:'codex_session',id:'00000000-0000-0000-0000-000000000001'});
   e({type:'codex_message',text:'Progress updated.'});
   e({type:'codex_usage',usage:{input_tokens:20,cached_input_tokens:4,output_tokens:6}});
   __h['nova-done']({payload:{thread:'nova',code:0}});
 });
 await cp.waitForFunction(()=>__prefs.nova_sessions['codex:nova'].turns===2);
 t(await cp.locator('#dock .nw-log').innerText().then(s=>s.includes('Progress updated.')&&s.includes('Codex · 26 tokens')&&!s.includes('≈$')),'Codex replies show per-turn token counts');
 await cp.selectOption('#stProvider','claude');
 await cp.waitForFunction(()=>__prefs.ai_provider==='claude');
 t(await cp.evaluate(()=>__prefs.nova_sessions.nova.id==='claude-session'&&!!__prefs.nova_sessions['codex:nova']),'switching the AI provider in Settings preserves both sessions');
 t(!codex.errs.length,'the Codex setup and reply have no page errors');
 await codex.b.close();
 console.log(`settings.js: ${ok} ok, ${bad} failed`); process.exit(bad?1:0);
})();
