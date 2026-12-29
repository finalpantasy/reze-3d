// Node 18+ smoke test for the app logic. No network or browser required.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const {createHash,webcrypto} = require('node:crypto');
const html = fs.readFileSync(path.join(__dirname,'index.html'),'utf8');
const script = html.split('<script>')[1].split('</script>')[0];

class Element {
  constructor(tag) {
    this.tagName = tag.toUpperCase();
    this.children = [];
    this.style = {setProperty:(k,v)=>this.style[k]=v};
  }
  append(...els) { this.children.push(...els); for (const el of els) el.parent=this; }
  getBoundingClientRect() {
    const left = this.parent.children.indexOf(this)*165 - this.parent.scrollLeft;
    return {left,right:left+155};
  }
  replaceChildren(...els) { this.children = els; }
  setAttribute(k,v) { this[k] = String(v); }
  getContext() {
    return {
      drawImage:(img,...coords) => { this.bitmap=img; this.crop=coords; },
      getImageData:(x,y,w,h) => {
        const [sx,sy] = this.crop, data = new Uint8ClampedArray(w*h*4);
        for (let row=0; row<h; row++) {
          const i=((row+y+sy)*this.bitmap.width+sx+x)*4;
          data.set(this.bitmap.rgba.subarray(i,i+w*4),row*w*4);
        }
        return {data};
      }
    };
  }
  querySelector(sel) {
    if (sel === '.tag') return this.children.find(c=>c.className==='tag');
    if (sel === '[aria-pressed=true]') return this.children.find(c=>c['aria-pressed']==='true');
    return this;
  }
  focus() { this.focused = true; }
  select() { this.selected = true; }
  scrollIntoView() {}
}
function app(crypto=webcrypto,decode=async img=>img,clipboard) {
  const nodes = new Map();
  for (const [,tag,id] of html.matchAll(/<(\w+) [^>]*?id="(\w+)"/g)) nodes.set(id,new Element(tag));
  nodes.get('unit').value = 'mm';
  const document = {getElementById:id=>nodes.get(id),createElement:t=>new Element(t)};
  const launch = new Function('document','createImageBitmap','navigator','globalThis',script +
    '\nreturn { $, validate, verdict, loadRun, sheetLayout, openFiles, document };');
  return launch(document,decode,{clipboard},{crypto});
}
const a = {id:'A1',row:0,col:0,params:[['width','1m']],bounds_m:[1,2,3],triangles:43,
  glb_bytes:512,build_ms:1,check_errors:0,check_warnings:0,check_clean:true};
const b = {...a,id:'A2',col:1,params:[['width','25cm + 25cm']],bounds_m:[0.5,2,3],
  triangles:32,brief:'2/2 expect pass',not_checked:[],problems:[],expect:{of:2,failed:0,text:'expect: 2 of 2 hold'}};
const c = {...a,id:'B1',row:1,failed:'Could not build the shape'};
const data = {script:'C:\\models\\shape.rz',rows:2,cols:2,variants:[a,b,c]};
const file = obj => ({text:async()=>JSON.stringify(obj)});
// Draw the contact sheet frames as compose_contact_sheet_png does, including failed builds.
function sheet(cols=2, rows=2, w=400, h=300, count=3) {
  const width=8+cols*(w+16), height=8+rows*(h+74);
  const rgba=new Uint8ClampedArray(width*height*4);
  const bg=[24,27,32,255], edge=[62,70,82,255];
  for (let i=0; i<rgba.length; i+=4) rgba.set(bg,i);
  for (let n=0; n<count; n++) {
    const x=8+n%cols*(w+16), y=8+Math.floor(n/cols)*(h+74);
    const right=x+w+7, bottom=y+h+65;
    for (let i=x; i<=right; i++) {
      rgba.set(edge,(y*width+i)*4);
      rgba.set(edge,(bottom*width+i)*4);
    }
    for (let j=y; j<=bottom; j++) {
      rgba.set(edge,(j*width+x)*4);
      rgba.set(edge,(j*width+right)*4);
    }
  }
  return {width,height,rgba,close(){}};
}
const bitmap=sheet();

async function test() {
  const {$, validate, verdict, loadRun, sheetLayout, openFiles, document} = app();
  assert.equal(verdict(a)[0],'unknown');
  assert.equal(verdict(b)[0],'pass');
  for (const record of [{brief:undefined},{brief:'1/2 expect pass'},{not_checked:null},
                        {problems:['unexpected issue']},{check_clean:false}]) {
    assert.equal(verdict({...b,...record})[0],'pending');
  }
  assert.equal(verdict({...b,expect:{of:1,failed:1,text:'miss'}})[0],'fail');
  assert.equal(verdict({...b,not_checked:['overlap']})[0],'pending');
  assert.equal(verdict({...b,check_warnings:2})[0],'pending');
  assert.equal(verdict({...b,check_errors:1})[0],'fail');
  assert.throws(()=>validate({...data,variants:[a,a]}));
  assert.throws(()=>validate({...data,variants:[{...b,bounds_m:[1,2]}]}));
  assert.throws(()=>validate({...data,variants:[{...a,id:'A2'},{...b,id:'A1'},c]}));
  assert.throws(()=>validate({...data,variants:[{...a,glb:'A2.glb'},b,c]}));
  assert.throws(()=>validate({...data,variants:[a,c]}));
  for (const params of [[],[['name','']], [['a','b'],['a','c']], [['a','b,c']], [['0','x']]]) {
    assert.throws(()=>validate({...data,variants:[{...a,params},b,c]}));
  }
  assert.throws(()=>sheetLayout(data,{width:15,height:25}));
  // The dimensions also fit a 1×2 or 2×1 grid. Only the original borders match.
  assert.throws(()=>sheetLayout({...data,rows:1,variants:[a,b]},bitmap));
  assert.throws(()=>sheetLayout({...data,cols:1,variants:[a,c]},bitmap));
  assert.throws(()=>sheetLayout(data,sheet(2,2,400,300,4)));
  for (const [w,h] of [[128,1024],[1024,128]]) {
    const size=sheetLayout(data,sheet(2,2,w,h));
    assert.deepEqual([size.width,size.height],[w,h]);
  }
  await openFiles([{...file({...data,demo:true,rows:1,variants:[a,b]}),name:'variants.json'},
                   {...bitmap,name:'contact_sheet.png'}]);
  assert.ok($('stage').hidden && !$('notice').hidden);
  await loadRun(file(data),bitmap);
  assert.equal($('title').textContent,'shape.rz');
  assert.match($('summary').textContent,/Grid checked only/);
  assert.equal($('grid').children.length,3);
  assert.ok(!$('stage').hidden && $('notice').hidden);
  assert.deepEqual($('current').children[0].crop,[12,42,400,300,0,0,400,300]);
  $('pin').onclick();
  document.onkeydown({key:'ArrowRight',target:$('pin'),preventDefault(){}});
  assert.equal($('name').textContent,'Variant A2');
  assert.equal($('split').hidden,false);
  for (const [pct,left,right] of [[0,'hidden','visible'],[100,'visible','hidden'],[50,'visible','visible']]) {
    $('split').value=String(pct);
    $('split').oninput();
    assert.deepEqual($('labels').children.map(el=>el.style.visibility),[left,right]);
  }
  assert.equal($('current').children[0].crop[0],428);
  assert.equal($('ref').children[0].crop[0],12);
  $('sort').value='triangles';
  $('sort').onchange();
  assert.equal($('name').textContent,'Variant A2');
  assert.equal($('grid').children[0].children[0].crop[0],428);
  assert.equal($('ref').children[0].crop[0],12);
  assert.equal($('metrics').children[1].children[3].textContent,'-500');
  $('unit').value='in';
  $('unit').onchange();
  assert.equal($('metrics').children[1].children[3].textContent,'-19.68504');
  await $('copy').onclick();
  assert.deepEqual(JSON.parse($('payload').value),{set:{width:'25cm + 25cm'}});
  assert.equal($('grid').children[0].title,'width = 25cm + 25cm');
  $('filters').children.at(-1).onclick();
  assert.equal($('grid').children.length,1);
  assert.ok($('copy').disabled && $('replaceSet').disabled && $('values').hidden);
  assert.equal($('details').children[0].textContent,c.failed);
  await loadRun(file(data));
  assert.ok($('stage').hidden && !$('pin').textContent.includes('Unpin'));
  await loadRun(file(data),{width:5,height:7,close(){}});
  assert.ok($('stage').hidden && !$('notice').hidden);
  await loadRun(file({...data,variants:[]}));
  assert.equal($('title').textContent,'shape.rz');
  assert.match($('notice').textContent,/Keeping the previous run/);
  const mixed={...b,id:'A1',col:0,glb:'A1.glb',params:[['width','25cm + 25cm'],['tone','"navy"'],['seed','3']]};
  await loadRun(file({...data,cols:1,rows:1,variants:[mixed]}));
  const grid=$('grid'), first=grid.children[0];
  assert.equal(first.children[2].children[0].children[0].textContent,'25cm + 25cm · "navy" · 3');
  assert.ok(first['aria-label'].includes('tone = "navy"'));
  await $('copy').onclick();
  const set={width:'25cm + 25cm',tone:'"navy"',seed:'3'};
  assert.deepEqual(JSON.parse($('payload').value),{set});
  $('replaceSet').checked=true;
  $('replaceSet').onchange();
  assert.ok($('payload').hidden);
  assert.match($('feedback').textContent,/replace_set/);
  await $('copy').onclick();
  assert.deepEqual(JSON.parse($('payload').value),{set,replace_set:true});

  const writes=[];
  const client=app(undefined,undefined,{writeText:async text=>writes.push(JSON.parse(text))});
  await client.loadRun(file({...data,cols:1,rows:1,variants:[mixed]}));
  const ui=client.$;
  const pending=ui('copy').onclick();
  ui('replaceSet').checked=true;
  ui('replaceSet').onchange();
  await pending;
  assert.match(ui('feedback').textContent,/replace_set/);
  await ui('copy').onclick();
  assert.deepEqual(writes,[{set},{set,replace_set:true}]);

  // A narrow horizontal strip puts A1 outside the viewport after sorting.
  Object.assign(grid,{scrollWidth:495,clientWidth:310,scrollLeft:0,getBoundingClientRect:()=>({left:0,right:310})});
  await loadRun(file({...data,variants:[a,b,{...c,failed:null,triangles:28}]}));
  assert.equal($('replaceSet').checked,false);
  $('sort').value='triangles';
  $('sort').onchange();
  assert.equal($('name').textContent,'Variant A1');
  assert.ok(grid.scrollLeft>0 && grid.children[2].getBoundingClientRect().right<=310);
  $('sort').value='grid';
  $('sort').onchange();
  assert.ok(grid.children[0].getBoundingClientRect().left>=0);
  await testSheetIdentity();
  await testKeyboardReview();
  console.log('Passed manifest, checksum, verdict, crop, selection, comparison, units, keyboard, copy and reload checks.');
}

async function testKeyboardReview() {
  const {$,document,loadRun,openFiles} = app(undefined,undefined,{writeText:async()=>{throw Error('denied');}});
  await loadRun(file(data),bitmap);
  const cards = $('grid').children;
  const arrow = target => document.onkeydown({key:'ArrowRight',target,preventDefault(){}});
  const stops = () => cards.map(card=>card.tabIndex);
  assert.deepEqual(stops(),[0,-1,-1]);
  $('pin').onclick();
  assert.match(cards[0]['aria-label'],/pinned/);
  arrow(cards[0]);
  assert.deepEqual(stops(),[-1,0,-1]);
  assert.ok(cards[1].focused);
  assert.match($('split')['aria-label'],/A1.*A2/);
  arrow($('split'));
  assert.equal($('name').textContent,'Variant A2');

  await $('copy').onclick();
  const payload = $('payload');
  assert.equal(payload.tagName,'TEXTAREA');
  assert.match(html,/<textarea[^>]+id="payload"[^>]+readonly/);
  assert.ok(!payload.hidden && payload.focused && payload.selected);
  arrow(payload);
  assert.equal($('name').textContent,'Variant A2');
  assert.ok(!payload.hidden);
  arrow(cards[1]);
  assert.deepEqual(stops(),[-1,-1,0]);
  assert.ok(payload.hidden && $('copy').disabled);
  assert.equal($('details').tabIndex,0);
  assert.equal($('details').children[0].textContent,c.failed);
  arrow(cards[2]);
  assert.equal($('details').tabIndex,-1);
  await openFiles([{name:'contact_sheet.png'}]);
  assert.ok(!$('notice').hidden && $('notice').focused);
  assert.equal($('name').textContent,'Variant A1');
}

async function testSheetIdentity() {
  // Mock the decoder so two different streams would give the same grid.
  const decoded = [];
  const decode = async blob => {
    decoded.push(Buffer.from(await blob.arrayBuffer()));
    return bitmap;
  };
  const bytes = Buffer.from([137,80,78,71,0,1,128,255]);
  const digest = createHash('sha256').update(bytes).digest('hex');
  const manifest = file({...data,contact_sheet_sha256:digest});
  const png = new Blob([bytes],{type:'image/png'});
  const {$,loadRun} = app(webcrypto,decode);
  await loadRun(manifest,png);
  assert.ok(!$('stage').hidden && $('notice').hidden);
  assert.match($('summary').textContent,/PNG checksum matched/);
  assert.deepEqual(decoded,[bytes]);

  await loadRun(manifest,new Blob([bytes.subarray(0,-1),Uint8Array.of(254)]));
  assert.ok($('stage').hidden && !$('values').hidden);
  assert.match($('notice').textContent,/checksum mismatch/);
  assert.doesNotMatch($('summary').textContent,/matched/);
  for (const bad of [null,'',digest.slice(1)]) {
    await loadRun(file({...data,contact_sheet_sha256:bad}),png);
    assert.ok($('stage').hidden);
    assert.match($('notice').textContent,/Invalid PNG checksum/);
  }
  const offline = app({},decode);
  await offline.loadRun(manifest,png);
  assert.ok(offline.$('stage').hidden && !offline.$('values').hidden);
  assert.match(offline.$('notice').textContent,/cannot verify/);
  const denied = app({subtle:{digest:async()=>{ throw Error('blocked'); }}},decode);
  await denied.loadRun(manifest,png);
  assert.ok(denied.$('stage').hidden && !denied.$('values').hidden);
  assert.equal(decoded.length,1);

  // A later selection wins even if a previous file is still being read.
  let finish;
  const pending = new Promise(resolve=>{ finish=resolve; });
  const slow = loadRun(manifest,{arrayBuffer:()=>pending});
  await loadRun(file({...data,script:'new.rz'}));
  finish(await png.arrayBuffer());
  await slow;
  assert.equal($('title').textContent,'new.rz');
  assert.ok($('stage').hidden && $('notice').hidden);
  assert.equal(decoded.length,1);

  await offline.loadRun(file(data),png);
  assert.ok(!offline.$('stage').hidden);
  assert.match(offline.$('summary').textContent,/Grid checked only/);

  // Pickers that only supply one file at a time may attach a verified PNG later.
  const before = decoded.length, phone = app(webcrypto,decode), ui = phone.$;
  const sheetFile = Object.assign(png,{name:'contact_sheet.png'});
  await phone.openFiles([{...manifest,name:'variants.json'}]);
  assert.match(ui('summary').textContent,/Open contact_sheet/);
  ui('pin').onclick();
  ui('grid').children[1].onclick();
  ui('sort').value='triangles';
  ui('sort').onchange();
  ui('replaceSet').checked=true;
  await phone.openFiles([Object.assign(new Blob(['wrong']),{name:sheetFile.name})]);
  assert.ok(ui('stage').hidden && !ui('values').hidden);
  assert.match(ui('notice').textContent,/checksum mismatch/);
  assert.equal(decoded.length,before);
  await phone.openFiles([sheetFile]);
  assert.ok(!ui('split').hidden && !ui('stage').hidden && ui('notice').hidden);
  assert.equal(ui('name').textContent,'Variant A2');
  assert.equal(ui('sort').value,'triangles');
  assert.equal(ui('replaceSet').checked,true);
  assert.equal(ui('ref').children[0].crop[0],12);
  assert.equal(ui('current').children[0].crop[0],428);
  assert.equal(decoded.length,before+1);
  await phone.openFiles([{...file(data),name:'variants.json'}]);
  await phone.openFiles([sheetFile]);
  assert.ok(ui('stage').hidden && !ui('notice').hidden);
  assert.equal(decoded.length,before+1);
}
test().catch(err => { console.error(err); process.exitCode=1; });
