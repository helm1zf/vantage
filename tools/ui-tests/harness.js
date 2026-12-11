// Opens the real UI (ui/index.html) in Chromium with a mocked Tauri backend and returns the page and the list of page errors.
// Shared test harness: opens the working copy of the UI with a mocked Tauri backend and returns the page.
const {chromium}=require('playwright'); const path=require('path');
exports.launch = async function(opts={}){
  const S=path.resolve(__dirname); const b=await chromium.launch(); const p=await b.newPage({viewport:opts.vp||{width:1400,height:860}, deviceScaleFactor:+(process.env.DSF||1)}); const errs=[];
  // Which controls the tests really press: recorded for the feature coverage report (tools/ui-tests/features.js).
  await p.exposeFunction('__vclick', (k) => require('./report.js').click(k));
  await p.addInitScript(() => { document.addEventListener('click', (e) => {
    const el = e.target && e.target.closest && e.target.closest('button,a,[data-chat],[data-open],.seg,.chip,.card,.arow'); if (!el) return;
    const keys = []; if (el.id) keys.push('#' + el.id);
    for (const a of el.attributes) if (a.name.startsWith('data-')) keys.push('[' + a.name + ']');
    for (const k of keys) { try { window.__vclick(k); } catch {} }
  }, true); });
  p.on('pageerror',e=>errs.push(e.message));   // nothing is filtered out: a page error is a failure
  await p.addInitScript((o)=>{ window.__calls=[]; window.__h={}; window.__extra=Object.assign({},o.extra||{}); localStorage.setItem('vantage.folder','/x/pengguna');
    const iso=(n)=>{const d=new Date();d.setDate(d.getDate()-n);const z=(x)=>String(x).padStart(2,'0');return d.getFullYear()+'-'+z(d.getMonth()+1)+'-'+z(d.getDate())};   // LOCAL date, like the app (toISOString is UTC and is a day behind for an hour after midnight in CET)
    const rc=(c,pos,s)=>({perusahaan:c,posisi:pos,skor:s,aksi:'LAMAR'});
    const reps=o.reports===false?[]:o.reportData?[{date:iso(0),text:'',pdf:null,data:o.reportData}]:[{date:iso(0),text:'',pdf:null,data:{ambang_skor:80,rekomendasi:[rc('Alpha GmbH','Werkstudent SAP',91),rc('Beta AG','Praktikum Data',84)],perlu_aksi:[]}}];
    const now=Date.now();
    const logs={nova:[{role:'nova',text:'Hai! Ada yang mau dibahas?',at:now-3600e3}],raka:[],lamaran:[],laras:[]};
    window.__prefs=Object.assign({tour:true,tourOff:true,lang:'en'},o.prefs||{});
    window.__TAURI__={core:{invoke:async(cmd,args)=>{ window.__calls.push({cmd,args}); switch(cmd){
      case 'scan': {const d=JSON.parse(JSON.stringify(MOCK)); d.reports=reps; if(o.inbox) d.inbox=o.inbox; if(o.scan) Object.assign(d,o.scan); const by=window.__extra&&window.__extra.scanByPath; if(by&&args&&by[args.path]) Object.assign(d,by[args.path]); return d;}
      case 'nova_status': return (window.__extra&&window.__extra.nova_status)||{installed:true,logged_in:true};
      case 'prefs_get': return window.__prefs; case 'prefs_set': window.__prefs[args.key]=args.value; return null;
      case 'nova_chat_load': return (logs[args.chat]||[]).slice(); case 'nova_quick': return {result:'WORK'};
      case 'nova_send': { const v=window.__extra.nova_send; if(v&&v.__throw) throw v.__throw; return v??null; }
      case 'master_cv': { const v=window.__extra&&window.__extra.master_cv; if(v&&v.__throw) throw v.__throw; return v||{files:[],cv_modified:0,raw_facts_modified:0}; } case 'skill_gaps': { const v=window.__extra&&window.__extra.skill_gaps; if(v&&v.__throw) throw v.__throw; return v||MOCK_GAPS; } case 'dir_files': return (window.__extra&&window.__extra.dir_files)||[];
      case 'search_settings_get': return window.__search||{kata_kunci:['Werkstudent SAP'],orte:['Hamburg'],vertragsarten:['Werkstudent'],ambang_skor:80,max_pro_bericht:5};
      case 'search_settings_set': window.__search=JSON.parse(JSON.stringify(args.settings)); return null;   // what was saved is what is read back, like the real file
      case 'existing_dirs': return (window.__extra&&window.__extra.existing_dirs)||(args&&args.paths)||[]; case 'fingerprint': return 'x'; case 'user_photo': return '';
      case 'app_update_check': { const v=window.__extra&&window.__extra.app_update_check; if(v&&v.__throw) throw v.__throw; return v||{configured:true,available:false,current:o.ver}; } case 'update_info': { const v=window.__extra&&window.__extra.update_info; if(v&&v.__throw) throw v.__throw; return v||{source:'github',current:'',latest:'',entries:[]}; }
      case 'release_notes': return []; case 'user_labels': return ['Pengguna']; case 'find_users': return (window.__extra&&window.__extra.find_users)||{users:[]};
      case 'restore_tracker': { const v=window.__extra&&window.__extra.restore_tracker; if(v&&v.__throw) throw v.__throw; if(window.__extra&&window.__extra.heal) window.__extra.scanByPath=JSON.parse(JSON.stringify(window.__extra.heal)); return v!==undefined?v:null; }
      default: { const v=window.__extra&&window.__extra[cmd]; if(v&&v.__throw) throw v.__throw; return v!==undefined?v:null; } }}}, event:{listen:(n,f)=>{window.__h[n]=f;}}}; }, Object.assign({ver:require('../../package.json').version}, opts));
  const uiRoot = path.resolve(__dirname, '../../ui');
  let url = require('url').pathToFileURL(path.join(uiRoot, 'index.html')).href;
  if (opts.desktopCsp) {
    const policy = require('../../src-tauri/tauri.conf.json').app.security.csp;
    const csp = Object.entries(policy).map(([name, value]) => name + ' ' + value).join('; ');
    url = 'http://tauri.localhost/index.html';
    await p.route('http://tauri.localhost/**', async route => {
      const file = path.resolve(uiRoot, '.' + decodeURIComponent(new URL(route.request().url()).pathname));
      if (!file.startsWith(uiRoot + path.sep)) return route.abort();
      await route.fulfill({ path: file, headers: { 'Content-Security-Policy': csp } });
    });
  }
  await p.goto(url); await p.waitForTimeout(1300);
  return {b,p,errs};
};
