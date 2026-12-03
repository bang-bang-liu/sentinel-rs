// Optional browser smoke test. No Node runtime is needed by the deployed tool.
// OFFERS_TEST_PLAYWRIGHT points to an existing Playwright package.
// --mock uses synthetic accounts. Live mode reads admin.token from stdin.
const {chromium}=require(process.env.OFFERS_TEST_PLAYWRIGHT||'playwright');
const fs=require('node:fs');
const path=require('node:path');
const http=require('node:http');
const assert=require('node:assert/strict');
const mock=true; // Always synthetic: this test never accepts production credentials.
let token=mock?'a'.repeat(64):fs.readFileSync(0,'utf8').trim();
const artifactDir=process.env.OFFERS_TEST_ARTIFACTS||path.join(require('node:os').tmpdir(),'sentinel-offers-ui');
fs.mkdirSync(artifactDir,{recursive:true});
const coupons=['plus-1-month-free','plus-1-month-50-pct-off','plus-2-months-50-pct-off','plus-3-months-50-pct-off','team-1-month-free'];
const epoch=1793595900;
let created=0;
const submitted=[];
let recentTask,holdTask=false;
let proxyWrites=0;
let server;let loginTasks=[];let reveals=[];let loginNetwork={mode:'direct',display:null,source:'startup'};
async function fixture(){
  const accounts=[['alpha@example.invalid',true,'eligible'],['beta@example.invalid',true,'not_eligible'],['pending@example.invalid',false,'unknown']].map(([email,has_token,result],i)=>({id:i+1,email,status:has_token?'registered':'pending_otp',has_token,free_trial:result,half_price:result,team_trial:i===0?'not_eligible':i===1?'eligible':'unknown',checked_at:epoch,latest_task_id:'11111111-1111-4111-8111-111111111111',last_confirmed:[],checks:coupons.map(coupon=>({task_id:'11111111-1111-4111-8111-111111111111',coupon,execution_status:'finished',eligibility:coupon==='team-1-month-free'?(i===0?'not_eligible':i===1?'eligible':'unknown'):result,reason:has_token?'confirmed':'missing_token',http_status:has_token?200:null,attempts:has_token?1:0,checked_at:epoch}))}));
  const task={coupons:[...coupons],task_id:'11111111-1111-4111-8111-111111111111',status:'completed',created_at:epoch,completed_accounts:3,total_accounts:3,completed_checks:3*coupons.length,total_checks:3*coupons.length,unknown_checks:coupons.length};
  let network={mode:'direct',display:null,source:'startup'};
  server=http.createServer(async(req,res)=>{
    res.setHeader('Cache-Control','no-store');
    res.setHeader('Content-Security-Policy',"default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
    const url=new URL(req.url,'http://localhost');
    if(url.pathname.startsWith('/api/')&&req.headers.authorization!==`Bearer ${token}`){res.writeHead(401,{'Content-Type':'application/json'});res.end(JSON.stringify({error:'authentication_required'}));return;}
    let data;
    if(url.pathname==='/api/relogin'){
      if(req.method==='POST'){let raw='';for await(const chunk of req)raw+=chunk;const body=JSON.parse(raw);assert.equal(body.account_id,2);loginTasks=[{task_id:'fixture-login-task',account_id:2,email:'beta@example.invalid',status:'succeeded',stage:'done',started_at:epoch,message:'模拟重登完成',events:[{stage:'session',at:epoch},{stage:'done',at:epoch}]}];res.statusCode=202;data={task_id:'fixture-login-task'};}else data=loginTasks;
    }
    else if(/^\/api\/accounts\/\d+\/credentials\/reveal$/.test(url.pathname)){const id=Number(url.pathname.split('/')[3]);reveals.push(id);data={id,email:accounts[id-1].email,password:`fixture-password-${id}`,totp_secret:`fixture-totp-${id}`};}
    else if(url.pathname==='/api/settings/relogin-proxy'){data=loginNetwork;}
    else if(url.pathname==='/api/settings/proxy'){
      if(req.method==='PUT'){
        let raw='';for await(const chunk of req)raw+=chunk;const body=JSON.parse(raw);
        if(body.mode==='proxy'){
          let proxy;try{proxy=new URL(body.proxy);}catch{}
          if(!proxy||!['http:','https:','socks5:','socks5h:'].includes(proxy.protocol)){res.statusCode=400;data={error:'invalid_proxy_url'};}
          else {network={mode:'proxy',display:`${proxy.protocol}//${proxy.username||proxy.password?'***@':''}${proxy.host}`,source:'dashboard'};proxyWrites++;}
        }else{network={mode:'direct',display:null,source:'dashboard'};proxyWrites++;}
      }
      data=data||network;
    }
    else if(url.pathname==='/api/tasks'&&req.method==='POST'){
      let raw='';for await(const chunk of req)raw+=chunk;const body=JSON.parse(raw);submitted.push(body);created++;
      const chosen=body.coupons;assert(Array.isArray(chosen)&&chosen.length&&chosen.every(c=>coupons.includes(c)));
      const chosenAccounts=body.scope==='all'?accounts:accounts.filter(a=>body.account_ids.includes(a.id));
      recentTask={...task,task_id:`22222222-2222-4222-8222-${String(created).padStart(12,'0')}`,coupons:chosen,status:holdTask?'running':'completed',total_accounts:chosenAccounts.length,completed_accounts:holdTask?0:chosenAccounts.length,total_checks:chosenAccounts.length*chosen.length,completed_checks:holdTask?0:chosenAccounts.length*chosen.length,unknown_checks:0};
      for(const account of chosenAccounts){account.latest_task_id=recentTask.task_id;for(const check of account.checks)if(chosen.includes(check.coupon)){check.task_id=recentTask.task_id;check.checked_at=epoch+created;}}
      res.statusCode=202;data={task_id:recentTask.task_id};
    }
    else if(url.pathname==='/api/tasks')data=recentTask?[recentTask,task]:[task];
    else if(url.pathname.endsWith('/export')){res.setHeader('Content-Type','text/csv');res.end('email,coupon\nalpha@example.invalid,plus-1-month-free\nbeta@example.invalid,team-1-month-free\n');return;}
    else if(url.pathname==='/api/accounts'){
      let items=accounts;const q=url.searchParams.get('q')||'',filter=url.searchParams.get('filter');
      items=items.filter(a=>a.email.includes(q));
      if(filter==='free')items=items.filter(a=>a.free_trial==='eligible');
      if(filter==='half')items=items.filter(a=>a.half_price==='eligible');
      if(filter==='team')items=items.filter(a=>a.team_trial==='eligible');
      if(filter==='missing_token')items=items.filter(a=>!a.has_token);
      if(filter==='unknown')items=items.filter(a=>[a.free_trial,a.half_price,a.team_trial].includes('unknown'));
      data={items,total:items.length,page:1,page_size:50,summary:{total:3,missing_token:1,free_eligible:1,half_eligible:1,team_eligible:1,pending:1}};
    }else if(/^\/api\/accounts\/\d+\/offers$/.test(url.pathname))data=accounts.find(a=>a.id===Number(url.pathname.split('/')[3]));
    else{const name=url.pathname==='/'?'index.html':url.pathname.slice(1);if(!['index.html','app.js','styles.css'].includes(name)){res.statusCode=404;res.end();return;}res.setHeader('Content-Type',name.endsWith('.js')?'text/javascript':name.endsWith('.css')?'text/css':'text/html');res.end(fs.readFileSync(path.join(__dirname,'..',name)));return;}
    res.setHeader('Content-Type','application/json');res.end(JSON.stringify(data));
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));return `http://127.0.0.1:${server.address().port}`;
}
(async()=>{
  const url=mock?await fixture():(process.env.OFFERS_TEST_URL||'http://127.0.0.1:8787');
  const browser=await chromium.launch({...(process.env.OFFERS_TEST_BROWSER_CHANNEL?{channel:process.env.OFFERS_TEST_BROWSER_CHANNEL}:process.platform==='win32'?{channel:'msedge'}:{}),headless:true});
  try{
    const context=await browser.newContext({viewport:{width:1440,height:1100},acceptDownloads:true});const page=await context.newPage();const pageErrors=[];
    page.on('pageerror',error=>pageErrors.push(error.message));
    await page.goto(url);await page.locator('#admin-token').fill('wrong');await page.locator('#unlock').click();await page.locator('#login-error').filter({hasText:'无效'}).waitFor();
    await page.locator('#admin-token').fill(token);await page.locator('#unlock').click();await page.locator('#dashboard').waitFor({state:'visible'});await page.locator('#account-rows tr').first().waitFor();
    const total=Number(await page.locator('#stat-total').innerText());assert(total>0);assert.equal(await page.locator('#admin-token').inputValue(),'');
    await page.locator('#proxy-url').waitFor({state:'attached'});await page.waitForFunction(()=>!document.getElementById('save-proxy').disabled);
    if(mock){
      assert.equal(await page.locator('#campaign-select').inputValue(),'team-1-month-free');
      assert.equal(await page.locator('#campaign-select option').count(),6);
      assert.equal(await page.locator('#stat-team').innerText(),'1');
      assert.equal(await page.locator('#account-rows tr').first().locator('td').count(),10);
      await page.locator('[data-filter="team"]').click();
      await page.waitForFunction(()=>{const rows=[...document.querySelectorAll('#account-rows tr')];return rows.length===1&&rows[0].textContent.includes('beta@example.invalid');});
      const teamRow=page.locator('#account-rows tr').first();
      assert.equal(await teamRow.locator('td').nth(3).innerText(),'不符合');
      assert.equal(await teamRow.locator('td').nth(7).innerText(),'符合');
      await teamRow.getByRole('button',{name:'查看 beta@example.invalid 的优惠详情'}).click();await page.locator('#details').waitFor({state:'visible'});
      assert.equal(await page.locator('.detail-offer').count(),5);
      assert((await page.locator('.detail-offer').last().innerText()).includes('team-1-month-free'));
      await page.locator('#close-details').click();
      await page.locator('[data-filter="free"]').click();
      await page.waitForFunction(()=>{const rows=[...document.querySelectorAll('#account-rows tr')];return rows.length===1&&rows[0].textContent.includes('alpha@example.invalid');});
      await page.locator('[data-filter="all"]').click();await page.waitForFunction(()=>document.querySelectorAll('#account-rows tr').length===3);
      await page.locator('#proxy-settings summary').click();assert((await page.locator('#proxy-current').innerText()).includes('直连'));
      await page.locator('#proxy-url').fill('ftp://proxy.example.invalid:8080');await page.locator('#save-proxy').click();await page.locator('#proxy-feedback.is-error').filter({hasText:'格式无效'}).waitFor();assert.equal(proxyWrites,0);
      const secret='fixture-secret';const credentials=['fixture-user',secret].join(':');const authority=[credentials,'example.invalid:1080'].join('@');await page.locator('#proxy-url').fill(`socks5h://${authority}`);await page.locator('#save-proxy').click();await page.locator('#proxy-feedback').filter({hasText:'代理已保存'}).waitFor();assert.equal(proxyWrites,1);assert.equal(created,0);assert.equal(await page.locator('#proxy-url').inputValue(),'');assert(!(await page.locator('#proxy-current').innerText()).includes(secret));assert((await page.locator('#proxy-current').innerText()).includes('socks5h://***@example.invalid:1080'));
      await page.locator('#refresh').click();await page.waitForTimeout(300);assert((await page.locator('#proxy-current').innerText()).includes('已保存设置'));
      await page.locator('#direct-proxy').click();await page.locator('#proxy-feedback').filter({hasText:'已保存直连设置'}).waitFor();assert.equal(proxyWrites,2);assert((await page.locator('#proxy-current').innerText()).includes('直连'));assert.equal(created,0);
    }
    assert.equal(reveals.length,0);
    await page.locator('[data-reveal="2"]').click();await page.locator('#credentials-dialog').waitFor({state:'visible'});
    assert.equal(await page.locator('#credential-password').inputValue(),'fixture-password-2');assert.equal(await page.locator('#credential-totp').inputValue(),'fixture-totp-2');
    assert((await page.locator('#credentials-account').innerText()).includes('beta@example.invalid'));
    assert.equal(await page.locator('#credential-password').getAttribute('type'),'password');await page.locator('#show-password').click();assert.equal(await page.locator('#credential-password').getAttribute('type'),'text');
    await page.screenshot({path:path.join(artifactDir,'credentials-fixture.png')});
    await page.locator('#close-credentials').click();assert.equal(await page.locator('#credential-password').inputValue(),'');assert.equal(await page.locator('#credential-totp').inputValue(),'');
    await page.locator('[data-relogin="2"]').click();await page.locator('#relogin-tasks').filter({hasText:'模拟重登完成'}).waitFor();assert.equal(loginTasks.length,1);
    await page.screenshot({path:path.join(artifactDir,mock?'mock-desktop.png':'sg-desktop.png'),fullPage:true});
    await page.locator('[data-filter="missing_token"]').click();
    await page.waitForFunction(()=>{const rows=[...document.querySelectorAll('#account-rows tr')];return rows.length>0&&rows.every(r=>r.children[2].textContent==='缺少令牌');});
    await page.locator('#account-rows .text-button').first().click();await page.locator('#details').waitFor({state:'visible'});assert((await page.locator('#detail-content').innerText()).includes('缺'));await page.locator('#close-details').click();
    await page.locator('[data-filter="all"]').click();await page.waitForFunction(expected=>document.querySelectorAll('#account-rows tr').length===Math.min(expected,50),total);await page.locator('#select-page').check();assert((await page.locator('#selection-count').innerText()).includes(String(Math.min(total,50))));await page.locator('#clear-selection').click();assert(await page.locator('#check-selected').isDisabled());
    if(mock){
      await page.locator('#search').fill('beta@');await page.waitForFunction(()=>document.querySelectorAll('#account-rows tr').length===1);await page.locator('#select-page').check();
      assert((await page.locator('#check-selected').innerText()).includes('1 项'));
      await page.locator('#check-selected').click();await page.waitForFunction(()=>document.querySelector('.task-count').textContent.startsWith('1 / 1'));
      assert.equal(created,1);assert.deepEqual(submitted[0],{scope:'selected',account_ids:[2],coupons:['team-1-month-free']});
      assert.equal(await page.locator('.task-campaigns').first().innerText(),'Team 免费 1 个月');
      assert.equal(await page.locator('#account-rows .prior-result').count(),4);
      await page.locator('#account-rows .text-button').first().click();await page.locator('#details').waitFor({state:'visible'});
      assert((await page.locator('.detail-offer').first().innerText()).includes('保留此前查询记录'));
      assert(!(await page.locator('.detail-offer').first().innerText()).includes('上次明确结果'));
      await page.locator('#close-details').click();
      await page.locator('#campaign-select').selectOption('plus-2-months-50-pct-off');
      assert((await page.locator('#check-all').innerText()).includes('3 项'));await page.locator('#check-all').click();
      await page.waitForFunction(()=>document.querySelector('.task-count').textContent.startsWith('3 / 3'));
      assert.deepEqual(submitted[1],{scope:'all',coupons:['plus-2-months-50-pct-off']});
      await page.locator('#campaign-select').selectOption('all');
      assert((await page.locator('#check-selected').innerText()).includes('5 项'));
      assert((await page.locator('#check-all').innerText()).includes('15 项'));
      await page.locator('#check-selected').click();await page.waitForFunction(()=>document.querySelector('.task-count').textContent.startsWith('5 / 5'));
      assert.deepEqual(submitted[2],{scope:'selected',account_ids:[2],coupons});
      holdTask=true;await page.locator('#campaign-select').selectOption('team-1-month-free');await page.locator('#check-selected').click();
      await page.locator('#progress-panel').waitFor({state:'visible'});
      assert.equal(await page.locator('#progress-count').innerText(),'0 / 1 项');
      assert((await page.locator('#progress-title').innerText()).includes('Team 免费 1 个月'));
      assert(await page.locator('#campaign-select').isDisabled());assert(await page.locator('#check-selected').isDisabled());assert(await page.locator('#check-all').isDisabled());
      holdTask=false;recentTask.status='completed';recentTask.completed_accounts=recentTask.total_accounts;recentTask.completed_checks=recentTask.total_checks;
      await page.locator('#refresh').click();await page.locator('#progress-panel').waitFor({state:'hidden'});assert(!(await page.locator('#campaign-select').isDisabled()));
      assert.equal(created,4);
      await page.locator('#search').fill('');await page.waitForFunction(()=>document.querySelectorAll('#account-rows tr').length===3);
      await page.screenshot({path:path.join(artifactDir,'mock-campaign-selection.png'),fullPage:true});
    }
    if(await page.locator('.task-export button').count()){const downloadPromise=page.waitForEvent('download');await page.locator('.task-export button').first().click();const download=await downloadPromise;await download.saveAs(path.join(artifactDir,mock?'mock-report.csv':'sg-report.csv'));assert.equal(await download.failure(),null);if(mock)assert(fs.readFileSync(path.join(artifactDir,'mock-report.csv'),'utf8').includes('team-1-month-free'));}
    assert.equal(await page.evaluate(()=>localStorage.length+sessionStorage.length),0);
    await page.locator('[data-reveal="2"]').click();await page.locator('#credentials-dialog').waitFor({state:'visible'});await page.keyboard.press('Escape');await page.locator('#logout').click();await page.locator('#login').waitFor({state:'visible'});assert.equal(await page.locator('#credential-password').inputValue(),'');assert.equal(await page.locator('#proxy-url').inputValue(),'');await page.reload();assert(await page.locator('#dashboard').isHidden());
    if(mock){await page.locator('#admin-token').fill(token);await page.locator('#unlock').click();await page.locator('#dashboard').waitFor({state:'visible'});await page.waitForFunction(()=>document.getElementById('proxy-current').textContent.includes('直连 · 已保存设置'));await page.locator('#logout').click();}
    assert.equal(pageErrors.length,0,pageErrors.join('\n'));
    console.log(JSON.stringify({mode:mock?'mock':'sg',total_accounts:total,checks:'credential reveal, masked values, clearing on close, relogin progress, login, auth failure, proxy settings, campaign selection, selected/all account payloads, check counts, active task locking, partial history, separate Team and Plus filters, details, selection, export, desktop, lock, memory-only token',page_errors:pageErrors.length,artifacts:artifactDir}));
  }finally{await browser.close();if(server)await new Promise(resolve=>server.close(resolve));token='';}
})().catch(error=>{console.error(error.message);if(server)server.close();process.exitCode=1;});
